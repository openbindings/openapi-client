use crate::diagnostics::{Code, CredentialReason};
use crate::diagnostics::{DiagnosticContext, DiagnosticReason, LimitKind, SelectionKind};
use crate::exact::{Value, ValueKind};
use crate::graph::ReferenceKind;
use crate::inspect::{Edition, Method};
pub(crate) use crate::media::{MediaType, media_matches, parse_media, specificity};
use crate::uri;
use crate::{Diagnostic, Header, Limits, Operation};
use base64::Engine;
use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    io::Write,
    sync::{Arc, OnceLock, atomic::Ordering},
};

/// Parameter namespace, independent from its name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[allow(missing_docs)]
pub enum ParameterLocation {
    Path,
    Query,
    /// An OpenAPI 3.2 parameter carrying the entire query. Supply forms with
    /// [`crate::RequestBuilder::querystring_fields`], JSON and text with
    /// [`crate::RequestBuilder::parameter`] and any other type with
    /// [`crate::RequestBuilder::serialized_parameter`].
    QueryString,
    Header,
    Cookie,
}
impl ParameterLocation {
    /// Parse the edition's location spelling.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "path" => Self::Path,
            "query" => Self::Query,
            "querystring" => Self::QueryString,
            "header" => Self::Header,
            "cookie" => Self::Cookie,
            _ => return None,
        })
    }
}
/// What a caller supplies for a parameter.
#[derive(Clone, Debug)]
pub(crate) enum ParameterValue {
    /// Owned scalar/array/flat-object value.
    Logical(Value),
    /// Content already in the declared media type.
    Serialized(Arc<[u8]>),
    /// A whole query that is already percent-encoded.
    Encoded(Arc<[u8]>),
}
/// An exact dynamic parameter value.
#[derive(Clone, Debug)]
pub(crate) struct ParameterInput {
    pub format: Option<crate::ArrayFormat>,
    /// Parameter namespace.
    pub location: ParameterLocation,
    /// Authored name; header lookup is case-insensitive.
    pub name: String,
    pub value: ParameterValue,
    /// Whether a header parameter's field is sensitive.
    pub sensitive: bool,
}
/// Finite request body with absence distinct from JSON null and empty raw bytes.
#[derive(Default)]
pub(crate) enum Body {
    /// No request body.
    #[default]
    Absent,
    /// Exact JSON token/subtree.
    Json(Value),
    /// Explicit finite bytes for a concretely elected media type.
    Raw(Arc<[u8]>),
    /// Finite bytes the caller serialized but did not encode.
    Serialized(Arc<[u8]>),
    /// Reusable admitted logical fields, encoded by the selected operation.
    Form(Vec<crate::form::ReadyField<'static>>),
    /// Unnamed parts, or form data as an ordered list.
    List(crate::form::PartList<'static>),
}
// One internal body view is authoritative for owned and borrowed routes.
#[derive(Clone, Copy)]
pub(crate) enum AdmittedBody<'a> {
    Absent,
    Json(&'a Value),
    Raw(&'a Arc<[u8]>),
    Serialized(&'a Arc<[u8]>),
    Form(&'a [crate::form::ReadyField<'a>]),
    List(&'a crate::form::PartList<'a>),
}
impl<'a> From<&'a Body> for AdmittedBody<'a> {
    fn from(body: &'a Body) -> Self {
        match body {
            Body::Absent => Self::Absent,
            Body::Json(v) => Self::Json(v),
            Body::Raw(v) => Self::Raw(v),
            Body::Serialized(v) => Self::Serialized(v),
            Body::Form(v) => Self::Form(v),
            Body::List(v) => Self::List(v),
        }
    }
}
/// Explicit per-call elections, with the default policy documented per field.
#[derive(Clone, Default)]
pub(crate) struct Selection {
    /// Index in the effective authored server array. None selects a unique usable server.
    pub server: Option<usize>,
    /// Server-variable overrides; values are checked after substitution.
    pub variables: BTreeMap<String, String>,
    /// Caller base URL replacing the effective servers; no server or variable is then elected.
    pub base_url: Option<String>,
    /// Exact concrete request media spelling (surrounding whitespace is trimmed).
    /// None selects a unique concrete declaration compatible with the supplied body.
    pub media: Option<String>,
    /// Index in the effective security alternatives, including an allowed empty alternative.
    /// Multiple authored alternatives require an election, regardless of supplied credentials.
    pub security: Option<usize>,
}
/// Supplied credential material. Debug is deliberately opaque.
#[derive(Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub(crate) enum CredentialValue {
    Basic { username: String, password: String },
    Bearer(String),
    ApiKey(String),
}
impl std::fmt::Debug for CredentialValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialValue([redacted])")
    }
}
/// A caller-supplied credential scoped to explicitly admitted HTTP(S) origins.
#[derive(Clone)]
pub struct Credential {
    /// Material suitable for the elected Security Scheme Object.
    pub(crate) value: CredentialValue,
    /// Origin URLs. Default ports and host/scheme case are compared canonically.
    pub(crate) origins: Vec<String>,
}
impl Credential {
    /// Scope bearer material to an explicit list of admitted origins.
    pub fn bearer(token: impl Into<String>, origins: Vec<String>) -> Self {
        Self {
            value: CredentialValue::Bearer(token.into()),
            origins,
        }
    }
    /// Scope HTTP Basic material to an explicit list of admitted origins.
    pub fn basic(
        username: impl Into<String>,
        password: impl Into<String>,
        origins: Vec<String>,
    ) -> Self {
        Self {
            value: CredentialValue::Basic {
                username: username.into(),
                password: password.into(),
            },
            origins,
        }
    }
    /// Scope API key material to an explicit list of admitted origins.
    pub fn api_key(value: impl Into<String>, origins: Vec<String>) -> Self {
        Self {
            value: CredentialValue::ApiKey(value.into()),
            origins,
        }
    }
}
impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credential([redacted])")
    }
}
/// Per-call data. No schema defaults are applied and no credentials are acquired.
#[derive(Default)]
pub(crate) struct Input {
    pub whole_query: Option<(String, Vec<crate::form::ReadyField<'static>>)>,
    /// Explicit elections.
    pub selection: Selection,
    /// Parameter values distinguished by name and location.
    pub parameters: Vec<ParameterInput>,
    /// Finite body.
    pub body: Body,
    /// Caller-supplied additional header fields, checked after all application.
    pub headers: Vec<Header>,
    /// Credentials keyed by declared security-scheme name.
    pub credentials: BTreeMap<String, Credential>,
}
/// One effective parameter with independently retained source/reference data.
#[derive(Clone)]
pub struct Parameter {
    /// Names of the effective security schemes whose credential can supply this parameter when
    /// their alternative is elected: API keys of its location and name and, for a Swagger 2.0
    /// header parameter named `Authorization`, the `basic` and `oauth2` schemes, which take that
    /// field.
    pub api_keys: Vec<String>,
    /// The query API keys whose names the whole-query form declares, with their schemes.
    pub form_keys: std::collections::BTreeMap<String, Vec<String>>,
    /// Array conventions for the declared query shapes.
    pub array_formats: crate::ArrayFormats,
    resolved: crate::graph::ResolvedReference,
    node: Value,
    name: String,
    location: ParameterLocation,
    required: bool,
    explode: bool,
    style: crate::style::Style,
    reserved: bool,
    only_objects: bool,
    unsupported: Option<&'static DiagnosticReason>,
    content: Option<crate::style::ContentCodec>,
    /// A `content` declaration that applies, also where `content` holds no codec for it.
    has_content: bool,
    fixed: bool,
    /// A Swagger 2.0 literal pair of this name has an empty value.
    fixed_empty: bool,
    pub(crate) query_form: Option<Box<MediaDeclaration>>,
    collection: Option<String>,
    schema_context: Option<SchemaDeclaration>,
}
impl std::fmt::Debug for Parameter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parameter")
            .field("location", &self.location)
            .field("required", &self.required)
            .finish_non_exhaustive()
    }
}
impl Parameter {
    fn config(&self) -> crate::style::Config {
        crate::style::Config {
            style: self.style,
            explode: self.explode,
            reserved: self.reserved,
            multipart: false,
            only_objects: self.only_objects,
        }
    }

    pub(crate) fn content_encoded(&self) -> bool {
        self.content.is_some()
    }
    /// Exact declared name; untrusted explicit-access data.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Parameter namespace.
    pub fn location(&self) -> ParameterLocation {
        self.location
    }
    /// Effective required flag after declaration checks.
    pub fn required(&self) -> bool {
        self.required
    }
    /// Whether a literal pair in the Paths key supplies this query parameter.
    pub fn supplied_by_key(&self) -> bool {
        self.fixed
    }
    /// Why this declaration cannot send any logical value. A supported declaration can
    /// still refuse a particular value during preparation. A `content` parameter whose
    /// media type this client does not write still takes
    /// [`RequestBuilder::serialized_parameter`](crate::RequestBuilder::serialized_parameter).
    pub fn unsupported_reason(&self) -> Option<&DiagnosticReason> {
        self.unsupported
    }
    /// Authored declaration/reference at its use site.
    pub fn authored(&self) -> Value {
        self.resolved.authored.clone()
    }
    /// Reference use-site siblings, chain and final target, retaining their owners.
    pub fn resolved(&self) -> crate::graph::ResolvedReference {
        self.resolved.clone()
    }
    /// Opaque schema with retained edition and dialect context.
    pub fn schema_description(&self) -> Option<crate::schema::SchemaDescription> {
        self.schema_context
            .as_ref()
            .map(SchemaDeclaration::describe)
    }
}
/// A schema value and its interpretation context; no evaluation is performed.
#[derive(Clone, Debug)]
pub(crate) struct SchemaDeclaration {
    pub value: Value,
    pub profile: crate::schema::SchemaProfile,
}
impl SchemaDeclaration {
    pub(crate) fn into_description(self) -> crate::schema::SchemaDescription {
        crate::schema::SchemaDescription {
            value: self.value,
            profile: self.profile,
        }
    }
    pub(crate) fn describe(&self) -> crate::schema::SchemaDescription {
        crate::schema::SchemaDescription {
            value: self.value.clone(),
            profile: self.profile.clone(),
        }
    }
}
/// An effective representation, retaining its original declaration.
#[derive(Clone, Debug)]
pub(crate) struct MediaDeclaration {
    /// Effective media type or range, including protocol-defined form choices.
    pub media_type: String,
    /// Original Media Type Object, Swagger consumes/produces string, or form
    /// parameter establishing an implicit Swagger form representation.
    pub authored: Value,
    /// Opaque payload schema.
    pub schema: Option<SchemaDeclaration>,
    /// Opaque encoding declarations.
    pub encoding: Option<Value>,
    /// Opaque sequential-item schema when declared.
    pub item_schema: Option<SchemaDeclaration>,
    /// Authoritative form shape for this representation only.
    pub fields: FieldDeclarations,
    /// Positional encoding declarations, when authored in OAS 3.2.
    pub prefix_encoding: Option<Value>,
    /// Repeated positional encoding declaration, when authored in OAS 3.2.
    pub item_encoding: Option<Value>,
}
/// A logical request body independent of the edition's declaration syntax.
#[derive(Clone, Debug)]
pub(crate) struct BodyDeclaration {
    /// Original declaration and local-reference provenance.
    pub declaration: crate::graph::ResolvedReference,
    /// Whether omitting the logical body is permitted.
    pub required: bool,
    /// Effective request representations. Malformed media keys are excluded;
    /// their original values remain accessible through `declaration`.
    pub media: Vec<MediaDeclaration>,
    /// No media constraint was declared; an explicit concrete type or the JSON codec determines it.
    /// Swagger form parameters still constrain the body to form representations.
    pub media_unrestricted: bool,
}
/// A logical form field; automatic form serialization is qualified separately.
#[derive(Clone, Debug)]
pub(crate) struct FieldDeclaration {
    /// Logical field name.
    pub name: String,
    /// Protocol obligation or a schema-validation hint; these are not interchangeable.
    pub requirement: FieldRequirement,
    /// Opaque field schema and vocabulary.
    pub schema: SchemaDeclaration,
    /// Authored declaration, retaining format/encoding details.
    pub authored: Value,
    /// Original field-specific Encoding Object, if present.
    pub encoding: Option<Value>,
}
/// Meaning of a field's requiredness declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldRequirement {
    /// No unconditional requirement is declared.
    Optional,
    /// A Swagger form parameter must be supplied.
    ProtocolRequired,
    /// A supported static schema required hint; preparation does not enforce it.
    SchemaRequired,
    /// Supported static inspection could not establish a complete required hint.
    UnknownHint,
}
/// Why field inspection cannot provide a complete shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldShapeReason {
    /// No schema was supplied for this representation.
    MissingSchema,
    /// A schema reference needs schema-aware resolution.
    SchemaReference,
    /// Composition or conditional schemas may contribute fields.
    Composition,
    /// The schema vocabulary or shape cannot be mechanically inspected.
    SchemaShape,
    /// A positional or nested multipart representation needs another body model.
    PositionalEncoding,
}
/// A typed unresolved fact with its actual source owner.
#[derive(Clone, Debug)]
pub struct FieldShapeIssue {
    /// Unresolved fact classification.
    pub reason: FieldShapeReason,
    /// Authored schema or media declaration requiring interpretation.
    pub source: Value,
}
/// Completeness of logical form-field inspection.
#[derive(Clone, Debug)]
pub(crate) enum FieldDeclarations {
    /// The body has no form representations.
    NotApplicable,
    /// Explicit logical fields are available.
    Declared(Vec<FieldDeclaration>),
}
/// An effective response declaration and its representations.
#[derive(Clone, Debug)]
pub struct ResponseDescription {
    /// Exact, range or default status selector.
    pub status: String,
    /// Original declaration and local-reference provenance.
    pub declaration: crate::graph::ResolvedReference,
    /// Effective response representations. Malformed media keys are excluded;
    /// their original values remain accessible through `declaration`.
    pub media: Vec<crate::inspect::MediaDescription>,
    /// Malformed content keys and the reason each was ignored.
    pub ignored_media: Vec<(String, Code)>,
}
/// One effective target choice, from `Operation::servers`. Swagger components become a
/// URL template without source rewriting.
#[derive(Clone, Debug)]
pub struct ServerDescription {
    /// Effective URL or URL template before variable substitution.
    pub url: String,
    /// Original variable declarations, when applicable.
    pub variables: Option<Value>,
    /// Original values contributing to this target; an empty list denotes the protocol default.
    pub authored: Vec<Value>,
}
/// A normalized OAuth flow, with original source retained by the owning requirement.
#[derive(Clone, Debug)]
pub struct OAuthFlowDescription {
    /// Common flow name: implicit, password, clientCredentials, authorizationCode
    /// or deviceAuthorization.
    pub flow: String,
    /// Authorization endpoint when applicable.
    pub authorization_url: Option<String>,
    /// Device authorization endpoint for the OpenAPI 3.2 flow.
    pub device_authorization_url: Option<String>,
    /// Token endpoint when applicable.
    pub token_url: Option<String>,
    /// Refresh endpoint when declared.
    pub refresh_url: Option<String>,
    /// Declared scope names and descriptions.
    pub scopes: BTreeMap<String, String>,
}
/// Edition-independent security mechanism classification.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum SecurityScheme {
    /// HTTP Basic credentials.
    Basic,
    /// HTTP bearer token; format is descriptive only.
    Bearer {
        /// Optional format hint.
        format: Option<String>,
    },
    /// API key sent under a declared name/location.
    ApiKey {
        /// Wire name.
        name: String,
        /// Wire location.
        location: ParameterLocation,
    },
    /// Caller-supplied OAuth bearer token; flows describe acquisition separately.
    OAuth2 {
        /// Normalized acquisition flows.
        flows: Vec<OAuthFlowDescription>,
        /// The place of each declared flow that could not be read and is missing from `flows`; a
        /// supplied token needs none of them.
        unreadable: Vec<Diagnostic>,
    },
    /// OpenID Connect discovery description; caller supplies bearer token.
    OpenIdConnect {
        /// Discovery URL, or the place of a scheme without a readable one; a supplied token
        /// needs none.
        url: Result<String, Diagnostic>,
    },
    /// Mutual TLS host identity; finite credential input does not implement it.
    MutualTls,
    /// A scheme that lacks what a request needs, such as an API key without its name or
    /// location, or whose reference cannot be resolved; then `declaration` holds the reference
    /// as its own target. It makes only the alternatives that name it unusable: preparing a request that
    /// elects one refuses with the same diagnostic.
    Malformed {
        /// What is wrong, and where.
        error: Diagnostic,
    },
    /// Retained mechanism outside this implementation's recognized profile.
    Unsupported {
        /// Original mechanism identifier.
        type_name: String,
    },
}
/// One declared scheme in a conjunctive security requirement.
#[derive(Clone, Debug)]
pub struct SecurityRequirement {
    /// Declared scheme identity.
    pub name: String,
    /// Authored scope or role names, available to callers for credential verification.
    pub scopes: Vec<String>,
    /// Original scheme declaration and reference provenance.
    pub declaration: crate::graph::ResolvedReference,
    /// Normalized security mechanism; credentials remain separate per-call inputs.
    pub scheme: SecurityScheme,
}
/// One effective security alternative. With no requirements and no undefined schemes,
/// it permits anonymous calls.
#[derive(Clone, Debug)]
pub struct SecurityAlternative {
    /// Original requirement object.
    pub authored: Value,
    /// All these declared schemes apply together.
    pub requirements: Vec<SecurityRequirement>,
    /// Names, in authored order, that correspond to no declared security scheme.
    /// OpenAPI requires each name to correspond to one, so any entry here makes this
    /// alternative unusable: preparing a request that elects it refuses with
    /// `UndefinedSecurityScheme`, and `requirements` lists only its declared schemes.
    /// In [explicit selection inspection](Operation::describe_for_security_selection),
    /// this also includes names whose declaration needs an unavailable resource.
    /// Preparing such a name still reports the original resource diagnostic.
    /// Other alternatives are unaffected.
    pub undefined_schemes: Vec<String>,
}
impl SecurityAlternative {
    /// Scheme names satisfied by one credential, in wire order. Unsupported
    /// mechanisms and mutual TLS do not consume a caller credential.
    pub fn credential_groups(&self) -> Vec<Vec<&str>> {
        let mut groups: Vec<Vec<&str>> = Vec::new();
        let mut indices = HashMap::new();
        let mut requirements: Vec<_> = self.requirements.iter().collect();
        requirements.sort_unstable_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
        for requirement in requirements {
            let (form, location, name) = match &requirement.scheme {
                SecurityScheme::Basic => ("basic", ParameterLocation::Header, "Authorization"),
                SecurityScheme::Bearer { .. }
                | SecurityScheme::OAuth2 { .. }
                | SecurityScheme::OpenIdConnect { .. } => {
                    ("bearer", ParameterLocation::Header, "Authorization")
                }
                SecurityScheme::ApiKey { name, location } => ("key", *location, name.as_str()),
                _ => continue,
            };
            let index = *indices
                .entry((form, field_identity(location, name)))
                .or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
            groups[index].push(&requirement.name);
        }
        groups
    }
}

pub(crate) fn sort_names(names: &mut [String]) {
    names.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

fn field_identity(location: ParameterLocation, name: &str) -> (ParameterLocation, String) {
    (
        location,
        if location == ParameterLocation::Header {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        },
    )
}

/// Common effective declarations for an explorer or dynamic caller.
#[derive(Clone, Debug)]
pub struct EffectiveOperationDescription {
    /// Authored path template.
    pub path: String,
    /// Exact HTTP method.
    pub method: Method,
    /// Optional operation ID.
    pub operation_id: Option<String>,
    /// Effective non-body parameter declarations.
    pub parameters: Vec<Parameter>,
    /// Effective logical body; ignored edition-specific body declarations are absent here.
    pub request_body: Option<crate::inspect::RequestBodyDescription>,
    /// Effective status and representation declarations.
    pub responses: Vec<ResponseDescription>,
    /// Authored Responses Object keys ignored because the edition does not define them.
    /// Specification extensions are omitted from this list.
    pub ignored_response_keys: Vec<String>,
    /// Whether the operation holds a `$ref`, which is ignored: OpenAPI defines no
    /// reference in place of an operation. What it points to is not part of this description.
    pub ignored_reference: bool,
    /// Effective security alternatives.
    pub security: Vec<SecurityAlternative>,
}

/// Inputs, security, and resolved response declarations for request negotiation.
/// Targets retain their original content maps, including unusable keys. A key
/// alone does not establish that a representation is available or supported.
/// For effective response representations use [`Operation::describe`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct NegotiationDescription {
    /// Authored path template.
    pub path: String,
    /// Effective non-body parameter declarations.
    pub parameters: Vec<Parameter>,
    /// Effective request body, including its representation details.
    pub request_body: Option<crate::inspect::RequestBodyDescription>,
    /// Status selectors paired with their resolved Response Objects.
    pub responses: Vec<(String, crate::graph::ResolvedReference)>,
    /// Effective security alternatives.
    pub security: Vec<SecurityAlternative>,
}

pub(crate) struct Compiled {
    default_target: OnceLock<Result<String, Diagnostic>>,
    parameters: Arc<[Parameter]>,
    usage: DescriptorUsage,
    path: String,
    query: String,
    fixed_names: HashSet<String>,
    request: OnceLock<Result<RequestDeclarations, Diagnostic>>,
}
struct RequestDeclarations {
    body: Option<BodyDeclaration>,
    responses: Vec<(String, Value)>,
    accept: OnceLock<Result<Option<Header>, Diagnostic>>,
}
/// Immutable request plan. Preparing or cloning it does not authorize a retry.
/// A host retaining this request also retains its operation, compiled declarations
/// and source graph. Release it after extracting transport facts when those owners
/// are unnecessary; a cloned body Arc can outlive the request independently.
#[derive(Clone)]
pub struct PreparedRequest {
    pub(crate) operation: Operation,
    pub(crate) compiled: Arc<Compiled>,
    pub(crate) method: Method,
    pub(crate) target: String,
    pub(crate) headers: Vec<Header>,
    pub(crate) body: Option<Arc<[u8]>>,
    pub(crate) body_kind: &'static str,
    pub(crate) requires_content_length: bool,
    pub(crate) limits: Limits,
    /// Redirects followed to derive this request; zero when prepared directly.
    pub(crate) redirects: usize,
    /// Every credential preparation applied, shared by the requests derived from it.
    pub(crate) applied: Arc<[AppliedCredential]>,
    /// Schemes of the applied credentials this request still carries, ascending.
    pub(crate) credential_schemes: Vec<String>,
}
/// Where preparation placed one security scheme's credential, and the origins it may reach.
#[derive(Clone)]
pub(crate) struct AppliedCredential {
    pub(crate) scheme: String,
    carrier: Carrier,
    /// The credential's granted origins, in the normal form `uri::origin` returns.
    origins: Vec<String>,
}
#[derive(Clone)]
enum Carrier {
    /// A field of this name: `Authorization`, or a header API key's declared name.
    Header(String),
    /// A query pair, by the name and value written to the target.
    Query { pairs: Vec<(String, String)> },
    /// A pair in the request's single `Cookie` field.
    Cookie,
}
fn decode_query(text: &str) -> Option<String> {
    uri::percent_decode(&text.replace('+', " ")).ok()
}
fn query_component_eq(a: &str, b: &str) -> bool {
    a == b
        || uri::percent_decode_bytes(a).is_ok_and(|v| uri::percent_decode_bytes(b).ok() == Some(v))
        || (a.contains('+') || b.contains('+'))
            && uri::percent_decode_bytes(&a.replace('+', " "))
                .is_ok_and(|v| uri::percent_decode_bytes(&b.replace('+', " ")).ok() == Some(v))
}
impl AppliedCredential {
    /// Whether a request with this target and these fields sends the credential.
    /// Preparation refuses a second field under a credential field's name, so a
    /// field of that name, or a `Cookie` field, is the credential's own field; a
    /// redirect only removes fields. A query credential is sent when a pair of
    /// the target's query percent-decodes to its name and value.
    pub(crate) fn carried_by(&self, target: &str, headers: &[Header]) -> bool {
        let named = |name: &str| headers.iter().any(|h| h.name().eq_ignore_ascii_case(name));
        match &self.carrier {
            Carrier::Header(name) => named(name),
            Carrier::Cookie => named("cookie"),
            Carrier::Query { pairs } => target.split_once('?').is_some_and(|(_, query)| {
                query.split('&').any(|pair| {
                    let (n, v) = pair.split_once('=').unwrap_or((pair, ""));
                    pairs.iter().any(|(name, value)| {
                        query_component_eq(n, name) && query_component_eq(v, value)
                    })
                })
            }),
        }
    }
    /// Whether the credential was granted for this origin, given as `uri::origin` returns it.
    pub(crate) fn permits(&self, origin: &str) -> bool {
        self.origins.iter().any(|granted| granted == origin)
    }
}
impl std::fmt::Debug for PreparedRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedRequest")
            .field("method", &self.method)
            .field("body_bytes", &self.body.as_ref().map(|b| b.len()))
            .finish()
    }
}

fn required_string(node: &Value, key: &str) -> Result<String, Diagnostic> {
    node.get(key)
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| node.error(Code::InvalidDeclaration))
}
fn bool_field(node: &Value, key: &str, default: bool) -> Result<bool, Diagnostic> {
    match node.get(key) {
        None => Ok(default),
        Some(v) => v.as_bool().ok_or_else(|| v.error(Code::InvalidDeclaration)),
    }
}
pub(crate) fn same_name(a: &str, b: &str, location: ParameterLocation) -> bool {
    if location == ParameterLocation::Header {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Admission for newly allocated per-operation descriptions. Original Value owners
/// are shared and are not charged as copied source bytes. Limits are per construction,
/// independent from both the admitted source owner and other compiled cache entries.
pub(crate) struct DescriptorWork<'a> {
    limits: &'a Limits,
    usage: DescriptorUsage,
    cancellation: Option<&'a crate::Cancellation>,
}
#[derive(Clone, Copy, Default)]
struct DescriptorUsage {
    bytes: usize,
    nodes: usize,
    references: usize,
}
impl<'a> DescriptorWork<'a> {
    pub(crate) fn new(limits: &'a Limits) -> Self {
        Self {
            limits,
            usage: DescriptorUsage::default(),
            cancellation: None,
        }
    }
    pub(crate) fn with_cancellation(
        limits: &'a Limits,
        cancellation: &'a crate::Cancellation,
    ) -> Self {
        Self {
            cancellation: Some(cancellation),
            ..Self::new(limits)
        }
    }
    fn checkpoint(&self) -> Result<(), Diagnostic> {
        #[cfg(test)]
        parameter_work_tests::CHECKPOINTS.with(|count| count.set(count.get() + 1));
        self.cancellation.map_or(Ok(()), crate::schema::checkpoint)
    }
    fn admit(
        used: &mut usize,
        amount: usize,
        maximum: usize,
        kind: LimitKind,
        source: &Value,
    ) -> Result<(), Diagnostic> {
        let actual = used.saturating_add(amount);
        if actual > maximum {
            return Err(source.error(Code::Limit).reasoned(DiagnosticReason::Limit {
                kind,
                maximum,
                actual,
            }));
        }
        *used = actual;
        Ok(())
    }
    pub(crate) fn entry(&mut self, source: &Value) -> Result<(), Diagnostic> {
        self.checkpoint()?;
        Self::admit(
            &mut self.usage.nodes,
            1,
            self.limits.nodes,
            LimitKind::DescriptorNodes,
            source,
        )
    }
    pub(crate) fn declaration(&mut self, source: &Value) -> Result<(), Diagnostic> {
        self.step(source)?;
        self.entry(source)
    }
    fn step(&mut self, source: &Value) -> Result<(), Diagnostic> {
        self.checkpoint()?;
        Self::admit(
            &mut self.usage.references,
            1,
            self.limits.descriptor_work,
            LimitKind::DescriptorWork,
            source,
        )
    }
    fn admit_text(&mut self, source: &Value, text: &str) -> Result<(), Diagnostic> {
        self.entry(source)?;
        Self::admit(
            &mut self.usage.bytes,
            text.len(),
            self.limits.document_bytes,
            LimitKind::DescriptorBytes,
            source,
        )
    }
    /// Account for a diagnostic that a description keeps.
    fn admit_diagnostic(&mut self, source: &Value, error: &Diagnostic) -> Result<(), Diagnostic> {
        self.admit_text(source, error.location().map_or("", |at| &at.pointer))
    }
    pub(crate) fn text(&mut self, source: &Value, text: &str) -> Result<String, Diagnostic> {
        self.admit_text(source, text)?;
        let mut copy = String::with_capacity(text.len());
        // Respect UTF-8 boundaries while observing cancellation during large copies.
        let mut start = 0;
        while start < text.len() {
            self.checkpoint()?;
            let mut end = (start + 8192).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            copy.push_str(&text[start..end]);
            start = end;
        }
        Ok(copy)
    }
    fn required(&mut self, source: &Value, key: &str) -> Result<String, Diagnostic> {
        let value = source
            .get(key)
            .ok_or_else(|| source.error(Code::InvalidDeclaration))?;
        self.text(
            &value,
            value
                .as_str()
                .ok_or_else(|| value.error(Code::InvalidDeclaration))?,
        )
    }
    pub(crate) fn optional(
        &mut self,
        source: &Value,
        key: &str,
    ) -> Result<Option<String>, Diagnostic> {
        source
            .get(key)
            .map(|value| {
                self.text(
                    &value,
                    value
                        .as_str()
                        .ok_or_else(|| value.error(Code::InvalidDeclaration))?,
                )
            })
            .transpose()
    }
    pub(crate) fn resolve(
        &mut self,
        graph: &crate::graph::Graph,
        source: &Value,
        kind: ReferenceKind,
    ) -> Result<crate::graph::ResolvedReference, Diagnostic> {
        self.declaration(source)?;
        let work_left = self.limits.descriptor_work - self.usage.references;
        let nodes_left = self.limits.nodes - self.usage.nodes;
        let remaining = work_left.min(nodes_left).min(self.limits.reference_steps);
        let mut hops = 0;
        let resolved = graph
            .resolve_counted(source, kind, remaining, &mut hops)
            .map_err(|error| {
                if error.code() == Code::Limit && remaining < self.limits.reference_steps {
                    let (kind, maximum) = if work_left <= nodes_left {
                        (LimitKind::DescriptorWork, self.limits.descriptor_work)
                    } else {
                        (LimitKind::DescriptorNodes, self.limits.nodes)
                    };
                    error.reasoned(DiagnosticReason::Limit {
                        kind,
                        maximum,
                        actual: maximum.saturating_add(1),
                    })
                } else {
                    error
                }
            });
        self.usage.references += hops;
        self.usage.nodes += hops;
        resolved
    }
}

impl Operation {
    pub(crate) fn schema_description(
        &self,
        value: Value,
        work: &mut DescriptorWork<'_>,
    ) -> Result<SchemaDeclaration, Diagnostic> {
        work.entry(&value)?;
        let profile = if let Some(scope) = self.store.graph.schemas.scope(crate::graph::key(&value))
        {
            match scope.profile.as_ref() {
                crate::schema::SchemaProfile::JsonSchema { dialect_uri } => {
                    let dialect_source = self
                        .store
                        .graph
                        .value(scope.root)
                        .get("$schema")
                        .or_else(|| {
                            self.store
                                .graph
                                .resource_root(&value)
                                .ok()?
                                .get("jsonSchemaDialect")
                        })
                        .unwrap_or_else(|| value.clone());
                    crate::schema::SchemaProfile::JsonSchema {
                        dialect_uri: work.text(&dialect_source, dialect_uri)?,
                    }
                }
                profile => profile.clone(),
            }
        } else if self.store.edition == Ok(Edition::Swagger20) {
            // Swagger's non-body parameter constraints are protocol positions.
            crate::schema::SchemaProfile::Swagger20
        } else {
            return Err(value.error(Code::UnsupportedSchema));
        };
        Ok(SchemaDeclaration { value, profile })
    }
    fn effective_parameter_references(
        &self,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Vec<crate::graph::ResolvedReference>, Diagnostic> {
        self.store.edition.clone()?;
        let mut parameters: Vec<crate::graph::ResolvedReference> = vec![];
        // One entry per identity records its stable output position and the list
        // that last declared it. This also refuses duplicates within either list.
        let mut identities = HashMap::new();
        for (level, list) in [
            self.path_field("parameters"),
            self.value().get("parameters"),
        ]
        .into_iter()
        .enumerate()
        {
            let Some(list) = list else { continue };
            for authored in list
                .elements()
                .ok_or_else(|| list.error(Code::InvalidDeclaration))?
            {
                let resolved =
                    work.resolve(&self.store.graph, &authored, ReferenceKind::Parameter)?;
                let p = &resolved.target;
                let location = work.required(p, "in")?;
                let mut name = work.required(p, "name")?;
                if location == "header" {
                    name.make_ascii_lowercase();
                }
                // Charge the identity lookup before hashing or allocating its entry.
                // Copied key bytes and map/vector entries have separate admissions.
                work.step(p)?;
                match identities.entry((location, name)) {
                    Entry::Occupied(mut entry) => {
                        let (index, previous_level) = *entry.get();
                        if previous_level == level {
                            return Err(p.error(Code::InvalidDeclaration));
                        }
                        entry.insert((index, level));
                        parameters[index] = resolved;
                    }
                    Entry::Vacant(entry) => {
                        work.entry(p)?;
                        entry.insert((parameters.len(), level));
                        work.entry(p)?;
                        parameters.push(resolved);
                    }
                }
            }
        }
        Ok(parameters)
    }
    // Presence overrides the root even when the operation clears the list.
    fn swagger_media(&self, key: &str) -> Option<Value> {
        self.value()
            .get(key)
            .or_else(|| self.store.json.root().get(key))
    }
    fn media_descriptions(
        &self,
        node: &Value,
        legacy_key: Option<&str>,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Vec<MediaDeclaration>, Diagnostic> {
        if let Some(key) = legacy_key {
            let Some(list) = self.swagger_media(key) else {
                return Ok(vec![]);
            };
            let mut seen = HashSet::new();
            let mut declared = vec![];
            for media in list
                .elements()
                .ok_or_else(|| list.error(Code::InvalidDeclaration))?
            {
                work.entry(&media)?;
                let key = media
                    .as_str()
                    .ok_or_else(|| media.error(Code::InvalidDeclaration))?;
                // As under `content` below, text that is no media type governs nothing. A type
                // listed twice is one.
                if !parse_media(key, true).is_ok_and(|m| seen.insert(m.to_string())) {
                    continue;
                }
                declared.push(MediaDeclaration {
                    media_type: work.text(&media, key)?,
                    schema: node
                        .get("schema")
                        .map(|v| self.schema_description(v, work))
                        .transpose()?,
                    encoding: None,
                    item_schema: None,
                    fields: FieldDeclarations::NotApplicable,
                    prefix_encoding: None,
                    item_encoding: None,
                    authored: media,
                });
            }
            return Ok(declared);
        }
        let Some(content) = node.get("content") else {
            return Ok(vec![]);
        };
        content
            .members()
            .ok_or_else(|| content.error(Code::InvalidDeclaration))?
            // Only syntactically valid media keys govern a representation. Exclude
            // other entries before inspecting their value; raw declarations retain them.
            .filter(|(key, _)| parse_media(key, true).is_ok())
            .map(|(key, value)| self.media_declaration(key, value, work))
            .collect()
    }
    fn media_declaration(
        &self,
        key: &str,
        value: Value,
        work: &mut DescriptorWork<'_>,
    ) -> Result<MediaDeclaration, Diagnostic> {
        let resolved = self.resolve_media(&value, work)?;
        let fields = FieldDeclarations::NotApplicable;
        Ok(MediaDeclaration {
            fields,
            prefix_encoding: (self.store.edition == Ok(Edition::OpenApi32))
                .then(|| resolved.get("prefixEncoding"))
                .flatten(),
            item_encoding: (self.store.edition == Ok(Edition::OpenApi32))
                .then(|| resolved.get("itemEncoding"))
                .flatten(),
            media_type: work.text(&value, key)?,
            authored: value,
            schema: resolved
                .get("schema")
                .map(|v| self.schema_description(v, work))
                .transpose()?,
            encoding: resolved.get("encoding"),
            item_schema: (self.store.edition == Ok(Edition::OpenApi32))
                .then(|| resolved.get("itemSchema"))
                .flatten()
                .map(|v| self.schema_description(v, work))
                .transpose()?,
        })
    }
    pub(crate) fn complete_media(
        &self,
        body: &BodyDeclaration,
        selected: &str,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Option<MediaDeclaration>, Diagnostic> {
        if !body.media.is_empty() {
            return Ok(None);
        }
        if self.store.edition == Ok(Edition::Swagger20) {
            // Swagger 2.0 writes the content key as the sole entry of `consumes`. One listed twice
            // is one.
            let list = self.swagger_media("consumes");
            let entry = list.as_ref().and_then(|l| l.at(0)).filter(|first| {
                let mut entries = list.iter().filter_map(Value::elements).flatten();
                entries.all(|e| e.as_str() == first.as_str())
            });
            let Some(entry) = entry.filter(|e| {
                e.as_str()
                    .is_some_and(|key| parse_media(key, true).is_err())
            }) else {
                return Ok(None);
            };
            parse_media(selected, false)?;
            let schema = body.declaration.target.get("schema");
            return Ok(Some(MediaDeclaration {
                media_type: work.text(&entry, selected)?,
                schema: schema
                    .map(|v| self.schema_description(v, work))
                    .transpose()?,
                encoding: None,
                item_schema: None,
                fields: self.form_fields(&self.effective_parameter_references(work)?, work)?,
                prefix_encoding: None,
                item_encoding: None,
                authored: entry,
            }));
        }
        let Some(content) = body.declaration.target.get("content") else {
            return Ok(None);
        };
        let Some(mut entries) = content.members() else {
            return Ok(None);
        };
        if entries.len() != 1 {
            return Ok(None);
        }
        let (key, value) = entries.next().unwrap();
        if parse_media(key, true).is_ok() {
            return Ok(None);
        }
        parse_media(selected, false)?;
        self.media_declaration(selected, value, work).map(Some)
    }
    // The protocol target is shared by body descriptions and content parameters.
    // Resolving this object does not inspect or interpret its payload schema.
    fn resolve_media(
        &self,
        value: &Value,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Value, Diagnostic> {
        work.entry(value)?;
        if value.kind() != ValueKind::Object {
            return Err(value.error(Code::InvalidDeclaration));
        }
        if value.get("$ref").is_some() {
            if self.store.edition != Ok(Edition::OpenApi32) {
                return Err(value.error(Code::InvalidDeclaration));
            }
            Ok(work
                .resolve(&self.store.graph, value, ReferenceKind::MediaType)?
                .target)
        } else {
            Ok(value.clone())
        }
    }
    /// The fields that Swagger 2.0 `formData` parameters declare.
    fn form_fields(
        &self,
        parameters: &[crate::graph::ResolvedReference],
        work: &mut DescriptorWork<'_>,
    ) -> Result<FieldDeclarations, Diagnostic> {
        let mut fields = vec![];
        for field in parameters {
            work.step(&field.target)?;
            if !field
                .target
                .get("in")
                .is_some_and(|v| v.as_str() == Some("formData"))
            {
                continue;
            }
            work.entry(&field.target)?;
            fields.push(FieldDeclaration {
                name: work.required(&field.target, "name")?,
                requirement: if bool_field(&field.target, "required", false)? {
                    FieldRequirement::ProtocolRequired
                } else {
                    FieldRequirement::Optional
                },
                encoding: None,
                schema: self.schema_description(field.target.clone(), work)?,
                authored: field.authored.clone(),
            });
        }
        Ok(if fields.is_empty() {
            FieldDeclarations::NotApplicable
        } else {
            FieldDeclarations::Declared(fields)
        })
    }
    pub(crate) fn body_description(
        &self,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Option<BodyDeclaration>, Diagnostic> {
        let edition = self.store.edition.clone()?;
        if edition == Edition::Swagger20 {
            let mut parameters = self.effective_parameter_references(work)?;
            let mut body_count = 0;
            let mut has_forms = false;
            let mut index = None;
            for (i, parameter) in parameters.iter().enumerate() {
                work.step(&parameter.target)?;
                let location = parameter.target.get("in");
                let location = location.as_ref().and_then(Value::as_str);
                body_count += usize::from(location == Some("body"));
                has_forms |= location == Some("formData");
                if index.is_none() && matches!(location, Some("body" | "formData")) {
                    index = Some(i);
                }
            }
            if body_count > 1 || body_count != 0 && has_forms {
                return Err(self.value().error(Code::InvalidDeclaration));
            }
            let Some(index) = index else {
                return Ok(None);
            };
            if body_count != 0 && parameters[index].target.get("schema").is_none() {
                return Err(parameters[index].target.error(Code::InvalidDeclaration));
            }
            let fields = if has_forms {
                self.form_fields(&parameters, work)?
            } else {
                FieldDeclarations::NotApplicable
            };
            // Move the resolved declaration so its provenance chain is not copied.
            let declaration = parameters.swap_remove(index);
            let required = match &fields {
                FieldDeclarations::Declared(fields) => {
                    let mut required = false;
                    for field in fields {
                        work.step(&field.authored)?;
                        required |= field.requirement == FieldRequirement::ProtocolRequired;
                    }
                    required
                }
                _ => bool_field(&declaration.target, "required", false)?,
            };
            let mut media = self.media_descriptions(&declaration.target, Some("consumes"), work)?;
            let media_unrestricted = self
                .swagger_media("consumes")
                .is_none_or(|v| v.elements().is_some_and(|mut v| v.next().is_none()));
            if has_forms && media_unrestricted {
                // formData itself supplies a protocol constraint even without
                // consumes. Keep both legal choices visible; do not guess an
                // application preference or send a JSON body for form fields.
                for media_type in ["application/x-www-form-urlencoded", "multipart/form-data"] {
                    work.entry(&declaration.target)?;
                    media.push(MediaDeclaration {
                        media_type: work.text(&declaration.target, media_type)?,
                        authored: declaration.target.clone(),
                        schema: None,
                        encoding: None,
                        item_schema: None,
                        fields: FieldDeclarations::NotApplicable,
                        prefix_encoding: None,
                        item_encoding: None,
                    });
                }
            }
            for representation in &mut media {
                work.step(&representation.authored)?;
                if parse_media(&representation.media_type, true).is_ok_and(|m| {
                    m.essence.starts_with("multipart/")
                        || m.essence == "application/x-www-form-urlencoded"
                }) && let FieldDeclarations::Declared(fields) = &fields
                {
                    let mut copied = Vec::new();
                    for field in fields {
                        work.declaration(&field.authored)?;
                        let name = work.text(&field.authored, &field.name)?;
                        copied.push(FieldDeclaration {
                            name,
                            requirement: field.requirement,
                            schema: field.schema.clone(),
                            encoding: field.encoding.clone(),
                            authored: field.authored.clone(),
                        });
                    }
                    representation.fields = FieldDeclarations::Declared(copied);
                }
            }
            work.entry(&declaration.target)?;
            return Ok(Some(BodyDeclaration {
                declaration,
                required,
                media,
                media_unrestricted: media_unrestricted && !has_forms,
            }));
        }
        // 3.0 supports requestBody only where HTTP explicitly defines request body
        // semantics and has consumers ignore it elsewhere. RFC 7231 §4.3.7 defines
        // no use for an OPTIONS payload.
        if edition == Edition::OpenApi30
            && !matches!(self.method(), Method::Post | Method::Put | Method::Patch)
        {
            return Ok(None);
        }
        let Some(body) = self.value().get("requestBody") else {
            return Ok(None);
        };
        let declaration = work.resolve(&self.store.graph, &body, ReferenceKind::RequestBody)?;
        let media = self.media_descriptions(&declaration.target, None, work)?;
        work.entry(&declaration.target)?;
        Ok(Some(BodyDeclaration {
            required: bool_field(&declaration.target, "required", false)?,
            declaration,
            media,
            media_unrestricted: false,
        }))
    }
    fn server_descriptions(
        &self,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Vec<ServerDescription>, Diagnostic> {
        if self.store.edition.clone()? != Edition::Swagger20 {
            return match self
                .value()
                .get("servers")
                .or_else(|| self.path_field("servers"))
                .or_else(|| self.store.json.root().get("servers"))
            {
                None => {
                    work.entry(&self.value())?;
                    Ok(vec![ServerDescription {
                        url: work.text(&self.value(), "/")?,
                        variables: None,
                        authored: vec![],
                    }])
                }
                Some(list) => {
                    let result = list
                        .elements()
                        .ok_or_else(|| list.error(Code::InvalidDeclaration))?
                        .map(|v| {
                            work.entry(&v)?;
                            work.entry(&v)?; // Retained authored contributor.
                            Ok(ServerDescription {
                                url: work.required(&v, "url")?,
                                variables: v.get("variables"),
                                authored: vec![v],
                            })
                        })
                        .collect::<Result<Vec<_>, Diagnostic>>()?;
                    Ok(if result.is_empty() {
                        work.entry(&self.value())?;
                        vec![ServerDescription {
                            url: work.text(&self.value(), "/")?,
                            variables: None,
                            authored: vec![],
                        }]
                    } else {
                        result
                    })
                }
            };
        }
        let root = self.store.json.root();
        let host_node = root.get("host");
        let path_node = root.get("basePath");
        let base = self
            .store
            .base
            .as_deref()
            .map(fluent_uri::UriRef::parse)
            .transpose()
            .map_err(|_| root.error(Code::InvalidDestination))?;
        // Check the authored path and effective schemes before falling back to
        // retrieval data. MissingBase can prompt a caller for a replacement URL.
        let path = work.optional(&root, "basePath")?.unwrap_or_default();
        if !path.is_empty() && !path.starts_with('/') || path.contains(['?', '#', '\\']) {
            return Err(path_node
                .as_ref()
                .unwrap_or(&root)
                .error(Code::InvalidDeclaration));
        }
        // `basePath` has no template expressions, so its braces are text of the path. A URI
        // holds none, and the server URL below would read them as variables.
        let path = path.replace('{', "%7B").replace('}', "%7D");
        // A scheme is case-insensitive (RFC 3986 §3.1), authored or retrieved.
        let known = |scheme: &str| {
            ["http", "https", "ws", "wss"]
                .into_iter()
                .find(|s| scheme.eq_ignore_ascii_case(s))
        };
        let schemes = self.value().get("schemes").or_else(|| root.get("schemes"));
        let mut scheme_values = match schemes.as_ref() {
            Some(v) => v
                .elements()
                .ok_or_else(|| v.error(Code::InvalidDeclaration))?
                .map(|v| {
                    work.entry(&v)?;
                    let scheme = v
                        .as_str()
                        .and_then(known)
                        .ok_or_else(|| v.error(Code::InvalidDeclaration))?;
                    Ok((work.text(&v, scheme)?, Some(v)))
                })
                .collect::<Result<Vec<_>, Diagnostic>>()?,
            None => vec![],
        };
        // Only an absent list defaults to the retrieval scheme. An explicit empty
        // list declares no usable scheme, so it never asks for a missing base.
        if let Some(declared) = schemes.as_ref().filter(|_| scheme_values.is_empty()) {
            return Err(declared.error(Code::InvalidDestination));
        }
        let host = match work.optional(&root, "host")? {
            Some(host) => host,
            None => work.text(
                &root,
                base.as_ref()
                    .and_then(|b| b.authority())
                    .ok_or_else(|| root.error(Code::MissingBase))?
                    .as_str(),
            )?,
        };
        DescriptorWork::admit(
            &mut work.usage.bytes,
            host.len().saturating_add(2),
            work.limits.document_bytes,
            LimitKind::DescriptorBytes,
            host_node.as_ref().unwrap_or(&root),
        )?;
        let authority =
            fluent_uri::UriRef::parse(format!("//{host}")).map_err(|_| {
                match host_node.as_ref() {
                    Some(node) => node.error(Code::InvalidDeclaration),
                    None => root.error(Code::InvalidDestination),
                }
            })?;
        if authority
            .authority()
            .is_none_or(|a| a.host().is_empty() || a.userinfo().is_some())
            || !authority.path().is_empty()
            || authority.query().is_some()
            || authority.fragment().is_some()
        {
            return Err(match host_node.as_ref() {
                Some(node) => node.error(Code::InvalidDeclaration),
                None => root.error(Code::InvalidDestination),
            });
        }
        if scheme_values.is_empty() {
            work.entry(&root)?;
            let scheme = base
                .as_ref()
                .and_then(|b| b.scheme())
                .ok_or_else(|| root.error(Code::MissingBase))?;
            // A retrieval scheme is not authored, so an unusable one is a destination refusal.
            let scheme =
                known(scheme.as_str()).ok_or_else(|| root.error(Code::InvalidDestination))?;
            scheme_values.push((work.text(&root, scheme)?, None));
        }
        scheme_values
            .into_iter()
            .map(|(scheme, source)| {
                work.entry(&root)?;
                DescriptorWork::admit(
                    &mut work.usage.bytes,
                    scheme
                        .len()
                        .saturating_add(3)
                        .saturating_add(host.len())
                        .saturating_add(path.len()),
                    work.limits.document_bytes,
                    LimitKind::DescriptorBytes,
                    source.as_ref().unwrap_or(&root),
                )?;
                let mut authored = vec![];
                for contributor in [host_node.clone(), path_node.clone(), source]
                    .into_iter()
                    .flatten()
                {
                    work.entry(&contributor)?;
                    authored.push(contributor);
                }
                Ok(ServerDescription {
                    url: format!("{scheme}://{host}{path}"),
                    variables: None,
                    authored,
                })
            })
            .collect()
    }
    fn choose_target(&self, selection: &Selection) -> Result<String, Diagnostic> {
        if let Some(base) = &selection.base_url {
            // The base URL replaces the effective servers, leaving none to elect.
            if let Some(index) = selection.server {
                return Err(Diagnostic::new(Code::InvalidSelection).election(
                    SelectionKind::Server,
                    Some(index),
                    None,
                ));
            }
            if let Some(name) = selection.variables.keys().next() {
                return Err(Diagnostic::new(Code::InvalidSelection).election(
                    SelectionKind::ServerVariable,
                    None,
                    Some(name.clone()),
                ));
            }
            return uri::base_target(base)
                .map_err(|e| e.election(SelectionKind::BaseUrl, None, None));
        }
        let root = self.store.json.root();
        if self.store.edition.clone()? != Edition::Swagger20 {
            let servers = self.inspect().servers;
            let base = match &servers {
                Some(value) => self.store.graph.retrieval_base(value),
                None => self.store.base.as_deref(),
            };
            return choose_server(servers.as_ref(), base, selection, &root, &self.store.limits);
        }
        if !selection.variables.is_empty() {
            return Err(root.error(Code::InvalidSelection));
        }
        let servers = self.server_descriptions(&mut DescriptorWork::new(&self.store.limits))?;
        let expand = |s: &ServerDescription| self.swagger_target(s);
        if let Some(i) = selection.server {
            return expand(
                servers
                    .get(i)
                    .ok_or_else(|| root.error(Code::InvalidSelection))?,
            );
        }
        let usable: Vec<_> = servers.iter().map(expand).collect();
        let good: Vec<_> = usable.iter().filter_map(|r| r.as_ref().ok()).collect();
        match good.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(usable
                .into_iter()
                .find_map(Result::err)
                .unwrap_or_else(|| root.error(Code::InvalidSelection))),
            _ => Err(root.error(Code::AmbiguousSelection)),
        }
    }
    fn swagger_target(&self, server: &ServerDescription) -> Result<String, Diagnostic> {
        uri::server_target(&server.url, self.store.base.as_deref())
    }
    // Server indices are local to the operation. A concrete key can use a
    // different index or inherit a different list at the same destination.
    fn has_server_at(
        &self,
        target: &str,
        election: &Selection,
        cancellation: &crate::Cancellation,
    ) -> Result<bool, Diagnostic> {
        if election.base_url.is_some() {
            return Ok(true);
        }
        let same = |base: String| {
            base.strip_suffix('/').unwrap_or(&base) == target.strip_suffix('/').unwrap_or(target)
        };
        if self.store.edition == Ok(Edition::Swagger20) {
            // Each effective scheme is a destination, in any order. One bounded
            // description pass checks them all, as an unelected choice may be
            // ambiguous. A description refusal, including a limit or
            // cancellation, leaves the key's destinations unknown, so it
            // propagates. A scheme that does not expand (ws, wss) is no
            // destination.
            let servers = self.server_descriptions(&mut DescriptorWork::with_cancellation(
                &self.store.limits,
                cancellation,
            ))?;
            return Ok(servers
                .iter()
                .any(|server| self.swagger_target(server).is_ok_and(same)));
        }
        let Some(servers) = self.inspect().servers else {
            return Ok(self.choose_target(&Selection::default()).is_ok_and(same));
        };
        let Some(entries) = servers.elements() else {
            return Ok(false);
        };
        Ok(entries.enumerate().any(|(index, server)| {
            let mut selected = Selection {
                server: Some(index),
                ..Selection::default()
            };
            if !election.variables.is_empty()
                && let Some(variables) = server.get("variables")
            {
                selected.variables.extend(
                    election
                        .variables
                        .iter()
                        .filter(|(name, _)| variables.get(name).is_some())
                        .map(|(k, v)| (k.clone(), v.clone())),
                );
            }
            self.choose_target(&selected).is_ok_and(same)
        }))
    }
    fn parameter_formats(
        &self,
        p: &Parameter,
        facts: &mut crate::schema_facts::FactWork<'_>,
    ) -> Result<crate::ArrayFormats, Diagnostic> {
        if p.location != ParameterLocation::Query {
            return Ok(crate::array_format::NONE);
        }
        let Some(schema) = &p.schema_context else {
            return Ok(crate::array_format::NONE);
        };
        if self.store.edition == Ok(Edition::Swagger20) || p.unsupported.is_some() || p.fixed {
            return Ok(crate::array_format::NONE);
        }
        crate::array_format::inspect(
            &self.store.graph,
            &crate::schema_facts::SchemaSelection(vec![crate::graph::key(&schema.value)]),
            p.config(),
            false,
            facts,
        )
        .map_err(|e| e.bind_graph(&self.store))
    }
    fn inspect_parameter_formats(
        &self,
        parameters: &mut [Parameter],
        cancel: &crate::Cancellation,
    ) -> Result<(), Diagnostic> {
        let mut facts = crate::schema_facts::FactWork::new(&self.store.limits, cancel);
        for p in parameters {
            p.array_formats = crate::array_format::hint(self.parameter_formats(p, &mut facts))?;
        }
        Ok(())
    }
    /// Inspect effective edition-independent inputs, representations and security.
    /// Target choices are separate: see `servers`. This performs no request preparation,
    /// credential acquisition or schema evaluation.
    /// Newly copied strings, entries and declaration/reference work have per-construction
    /// budgets controlled by document_bytes, nodes and descriptor_work respectively.
    /// Each reference chain is independently bounded by reference_steps.
    /// Retained source owners and other compiled cache entries are separate resource domains.
    pub fn describe(&self) -> Result<EffectiveOperationDescription, Diagnostic> {
        self.describe_with_cancellation(&crate::Cancellation::default())
    }
    /// Inspect effective declarations with bounded selected schema work and cancellation.
    pub fn describe_with_cancellation(
        &self,
        cancellation: &crate::Cancellation,
    ) -> Result<EffectiveOperationDescription, Diagnostic> {
        self.describe_inner(cancellation, false, None)
            .map_err(|e| e.bind_graph(&self.store))
    }
    /// Inspect the request and resolved response declarations for content negotiation.
    /// OpenAPI 3.2 response content keys require no Media Type Object dereference.
    /// Earlier editions retain their usual declaration checks. The same per-description
    /// budgets as [`Self::describe`] apply, including to repeated response keys.
    pub fn describe_for_negotiation(
        &self,
        cancellation: &crate::Cancellation,
    ) -> Result<NegotiationDescription, Diagnostic> {
        self.negotiation(cancellation, None)
    }

    /// Like [negotiation](Self::describe_for_negotiation), but retain alternatives
    /// when a security scheme needs an unavailable external resource. The second
    /// result identifies the first such need. Affected names remain in
    /// [SecurityAlternative::undefined_schemes] at the original alternative index.
    /// Never treat a partial requirement as complete or choose an implicit fallback.
    /// This does not fetch resources or relax any request preparation checks.
    pub fn describe_for_security_selection(
        &self,
        cancellation: &crate::Cancellation,
    ) -> Result<(NegotiationDescription, Option<Diagnostic>), Diagnostic> {
        let mut missing = None;
        let description = self.negotiation(cancellation, Some(&mut missing))?;
        Ok((description, missing.map(|e| e.bind_graph(&self.store))))
    }

    fn negotiation(
        &self,
        cancellation: &crate::Cancellation,
        missing: Option<&mut Option<Diagnostic>>,
    ) -> Result<NegotiationDescription, Diagnostic> {
        let d = self
            .describe_inner(cancellation, true, missing)
            .map_err(|e| e.bind_graph(&self.store))?;
        Ok(NegotiationDescription {
            path: d.path,
            parameters: d.parameters,
            request_body: d.request_body,
            responses: d
                .responses
                .into_iter()
                .map(|r| (r.status, r.declaration))
                .collect(),
            security: d.security,
        })
    }
    /// Effective target choices in election order, built on each call under the same
    /// per-construction budgets as `describe`. Operations often inherit one list: for
    /// OpenAPI 3.x, `inspect().servers` is the declaration they share, so a caller
    /// describing many operations can build each distinct list once.
    pub fn servers(&self) -> Result<Vec<ServerDescription>, Diagnostic> {
        self.servers_with_cancellation(&crate::Cancellation::default())
    }
    /// Effective target choices with cancellation checkpoints.
    pub fn servers_with_cancellation(
        &self,
        cancellation: &crate::Cancellation,
    ) -> Result<Vec<ServerDescription>, Diagnostic> {
        cancellation
            .check()
            .and_then(|()| {
                self.server_descriptions(&mut DescriptorWork::with_cancellation(
                    &self.store.limits,
                    cancellation,
                ))
            })
            .map_err(|e| e.bind_graph(&self.store))
    }
    fn describe_inner(
        &self,
        cancellation: &crate::Cancellation,
        negotiation: bool,
        missing: Option<&mut Option<Diagnostic>>,
    ) -> Result<EffectiveOperationDescription, Diagnostic> {
        let mut work = DescriptorWork::with_cancellation(&self.store.limits, cancellation);
        let mut facts = crate::schema_facts::FactWork::new(&self.store.limits, cancellation);
        let mut parameters = self.parameter_declarations(
            &crate::paths_key::fixed_names(crate::paths_key::components(self.path()).1),
            &mut work,
        )?;
        self.inspect_parameter_formats(&mut parameters, cancellation)?;
        let request_body = self
            .body_description(&mut work)?
            .map(|body| self.describe_body(body, &mut work, &mut facts))
            .transpose()?;
        let mut responses = vec![];
        let mut ignored_response_keys = vec![];
        for (status, declaration) in
            self.response_declarations(&mut work, Some(&mut ignored_response_keys))?
        {
            let keys_only = negotiation && self.store.edition == Ok(Edition::OpenApi32);
            let media = if keys_only {
                admit_response_keys(&declaration.target, &mut work)?;
                Vec::new()
            } else {
                self.media_descriptions(
                    &declaration.target,
                    (self.store.edition == Ok(Edition::Swagger20)).then_some("produces"),
                    &mut work,
                )?
            };
            work.entry(&declaration.target)?;
            responses.push(ResponseDescription {
                status,
                ignored_media: if keys_only {
                    Vec::new()
                } else {
                    ignored_media(&declaration.target, &mut work)?
                },
                declaration,
                media: media
                    .into_iter()
                    .map(|media| self.describe_media(media, &mut work, &mut facts))
                    .collect::<Result<_, _>>()?,
            });
        }
        let node = self.value();
        Ok(EffectiveOperationDescription {
            path: work.text(&node, self.path())?,
            method: self.method(),
            operation_id: node
                .get("operationId")
                .filter(|v| v.as_str().is_some())
                .map(|v| work.text(&v, v.as_str().expect("string operation ID")))
                .transpose()?,
            parameters,
            request_body,
            responses,
            ignored_response_keys,
            ignored_reference: node.get("$ref").is_some(),
            security: self.security_descriptions(&mut work, missing)?,
        })
    }
    fn response_declarations(
        &self,
        work: &mut DescriptorWork<'_>,
        mut ignored_keys: Option<&mut Vec<String>>,
    ) -> Result<Vec<(String, crate::graph::ResolvedReference)>, Diagnostic> {
        let mut result = vec![];
        if let Some(responses) = self.value().get("responses") {
            let edition = self.store.edition.clone()?;
            for (key, value) in responses
                .members()
                .ok_or_else(|| responses.error(Code::InvalidDeclaration))?
            {
                work.step(&value)?;
                if !edition.is_response_key(key) {
                    if let Some(keys) = ignored_keys.as_deref_mut()
                        && !key.starts_with("x-")
                    {
                        keys.push(work.text(&value, key)?);
                    }
                    continue;
                }
                let declaration =
                    work.resolve(&self.store.graph, &value, ReferenceKind::Response)?;
                let key = work.text(&value, key)?;
                work.entry(&value)?;
                result.push((key, declaration));
            }
            // Tools for Swagger 2.0 and OpenAPI 3.0 read an empty object as an absent one, and
            // neither says anything of the request. Swagger 2.0 has no status ranges, so one
            // that holds only `2XX` declares no response either.
            let empty = responses.members().is_some_and(|mut m| m.next().is_none());
            let callable = edition == Edition::Swagger20 || empty && edition == Edition::OpenApi30;
            if result.is_empty() && !callable {
                return Err(responses.error(Code::InvalidDeclaration));
            }
        }
        Ok(result)
    }
    fn security_descriptions(
        &self,
        work: &mut DescriptorWork<'_>,
        mut missing: Option<&mut Option<Diagnostic>>,
    ) -> Result<Vec<SecurityAlternative>, Diagnostic> {
        let Some(security) = self
            .value()
            .get("security")
            .or_else(|| self.store.json.root().get("security"))
        else {
            return Ok(vec![]);
        };
        let root = self.store.json.root();
        let edition = self.store.edition.clone()?;
        let mut alternatives = vec![];
        for authored in security
            .elements()
            .ok_or_else(|| security.error(Code::InvalidDeclaration))?
        {
            work.entry(&authored)?;
            let mut requirements = vec![];
            let mut undefined_schemes = vec![];
            for (name, scopes_source) in authored
                .members()
                .ok_or_else(|| authored.error(Code::InvalidDeclaration))?
            {
                // A name that corresponds to no declared scheme makes only this
                // alternative unusable; the others are described as declared.
                let source = security_source(&self.store.graph, &root, name, &scopes_source);
                // In OpenAPI 3.2 a name can itself be the reference.
                let written = source.as_ref().ok().cloned().flatten();
                let written = written.unwrap_or_else(|| scopes_source.clone());
                let resolved = source.and_then(|source| {
                    source
                        .map(|v| work.resolve(&self.store.graph, &v, ReferenceKind::SecurityScheme))
                        .transpose()
                });
                let declared = match (resolved, missing.as_deref_mut()) {
                    (Ok(Some(d)), _) => Some((describe_security(&d.target, edition, work)?, d)),
                    (Ok(None), _) => {
                        undefined_schemes.push(work.text(&authored, name)?);
                        continue;
                    }
                    (Err(error), Some(first)) if error.code() == Code::ResourceUnavailable => {
                        first.get_or_insert(error);
                        work.step(&scopes_source)?;
                        None
                    }
                    // Not a defect of the description: the caller can supply the resource, stop
                    // the work or raise the limit.
                    (Err(error), _)
                        if matches!(
                            error.code(),
                            Code::ResourceUnavailable | Code::Cancelled | Code::Limit
                        ) =>
                    {
                        return Err(error);
                    }
                    (Err(error), _) => {
                        work.admit_diagnostic(&written, &error)?;
                        let declaration = crate::graph::ResolvedReference {
                            authored: written.clone(),
                            target: written.clone(),
                            summary: None,
                            description: None,
                            chain: vec![written],
                            canonical: true,
                            path_item_conflicts: vec![],
                        };
                        Some((SecurityScheme::Malformed { error }, declaration))
                    }
                };
                let mut scopes = vec![];
                for scope in scopes_source
                    .elements()
                    .ok_or_else(|| scopes_source.error(Code::InvalidDeclaration))?
                {
                    scopes.push(
                        work.text(
                            &scope,
                            scope
                                .as_str()
                                .ok_or_else(|| scope.error(Code::InvalidDeclaration))?,
                        )?,
                    );
                }
                work.entry(&scopes_source)?;
                let Some((scheme, declaration)) = declared else {
                    undefined_schemes.push(work.text(&authored, name)?);
                    continue;
                };
                requirements.push(SecurityRequirement {
                    name: work.text(&authored, name)?,
                    scopes,
                    declaration,
                    scheme,
                });
            }
            alternatives.push(SecurityAlternative {
                authored,
                requirements,
                undefined_schemes,
            });
        }
        Ok(alternatives)
    }
}

/// The scheme a requirement names, or `None` when the name corresponds to no declared
/// scheme. OpenAPI 3.2 reads such a name as a URI reference instead.
fn security_source(
    graph: &crate::graph::Graph,
    root: &Value,
    name: &str,
    requirement: &Value,
) -> Result<Option<Value>, Diagnostic> {
    let schemes = if Edition::detect(root)? == Edition::Swagger20 {
        root.get("securityDefinitions")
    } else {
        root.get("components")
            .and_then(|v| v.get("securitySchemes"))
    };
    if let Some(scheme) = schemes.and_then(|v| v.get(name)) {
        return Ok(Some(scheme));
    }
    if Edition::detect(root)? == Edition::OpenApi32 {
        return graph
            .target(
                requirement,
                name,
                ReferenceKind::SecurityScheme,
                Edition::OpenApi32,
            )
            .map(|(value, _)| Some(value));
    }
    Ok(None)
}
fn string_value(source: &Value, key: &str) -> Result<Value, Diagnostic> {
    source
        .get(key)
        .filter(|value| value.as_str().is_some())
        .ok_or_else(|| source.error(Code::InvalidDeclaration))
}
fn optional_string_value(source: &Value, key: &str) -> Result<Option<Value>, Diagnostic> {
    source
        .get(key)
        .map(|value| {
            if value.as_str().is_some() {
                Ok(value)
            } else {
                Err(value.error(Code::InvalidDeclaration))
            }
        })
        .transpose()
}
#[derive(Clone, Copy)]
enum SecurityMechanism {
    Basic,
    Bearer,
    ApiKey,
    OAuth2,
    OpenIdConnect,
    MutualTls,
    Unsupported,
}
/// A declared OAuth flow under its common name, or why it cannot be read. `Err` from `visit` ends
/// the walk.
fn visit_oauth_flows(
    mut visit: impl FnMut(Result<(&'static str, &Value), Diagnostic>) -> Result<(), Diagnostic>,
    scheme: &Value,
    edition: Edition,
) -> Result<(), Diagnostic> {
    let read = |name: &str, value: &Value| {
        let name = match (edition, name) {
            (_, "implicit") => "implicit",
            (_, "password") => "password",
            (Edition::Swagger20, "application") => "clientCredentials",
            (Edition::Swagger20, "accessCode") => "authorizationCode",
            (Edition::OpenApi30 | Edition::OpenApi31 | Edition::OpenApi32, "clientCredentials") => {
                "clientCredentials"
            }
            (Edition::OpenApi30 | Edition::OpenApi31 | Edition::OpenApi32, "authorizationCode") => {
                "authorizationCode"
            }
            (Edition::OpenApi32, "deviceAuthorization") => "deviceAuthorization",
            _ => return Err(value.error(Code::InvalidDeclaration)),
        };
        if matches!(name, "implicit" | "authorizationCode") {
            string_value(value, "authorizationUrl")?;
        }
        if name == "deviceAuthorization" {
            string_value(value, "deviceAuthorizationUrl")?;
        }
        if matches!(
            name,
            "password" | "clientCredentials" | "authorizationCode" | "deviceAuthorization"
        ) {
            string_value(value, "tokenUrl")?;
        }
        // Even endpoints unused by this flow must retain their declared string shape.
        optional_string_value(value, "authorizationUrl")?;
        optional_string_value(value, "tokenUrl")?;
        optional_string_value(value, "refreshUrl")?;
        if edition == Edition::OpenApi32 {
            optional_string_value(value, "deviceAuthorizationUrl")?;
        }
        let scopes = value
            .get("scopes")
            .ok_or_else(|| value.error(Code::InvalidDeclaration))?;
        for (_, description) in scopes
            .members()
            .ok_or_else(|| scopes.error(Code::InvalidDeclaration))?
        {
            if description.as_str().is_none() {
                return Err(description.error(Code::InvalidDeclaration));
            }
        }
        Ok(name)
    };
    if edition == Edition::Swagger20 {
        let name = string_value(scheme, "flow")
            .and_then(|flow| read(flow.as_str().expect("checked string"), scheme));
        return visit(name.map(|name| (name, scheme)));
    }
    let Some(flows) = scheme.get("flows") else {
        return visit(Err(scheme.error(Code::InvalidDeclaration)));
    };
    let Some(members) = flows.members() else {
        return visit(Err(flows.error(Code::InvalidDeclaration)));
    };
    for (name, value) in members {
        if !name.starts_with("x-") {
            visit(read(name, &value).map(|name| (name, &value)))?;
        }
    }
    Ok(())
}
/// Validate without allocating descriptions, scope maps or endpoint strings.
fn security_mechanism(scheme: &Value, edition: Edition) -> Result<SecurityMechanism, Diagnostic> {
    Ok(match string_value(scheme, "type")?.as_str().unwrap() {
        "basic" if edition == Edition::Swagger20 => SecurityMechanism::Basic,
        "http" if edition != Edition::Swagger20 => {
            let mechanism = string_value(scheme, "scheme")?;
            if mechanism.as_str().unwrap().eq_ignore_ascii_case("basic") {
                SecurityMechanism::Basic
            } else if mechanism.as_str().unwrap().eq_ignore_ascii_case("bearer") {
                SecurityMechanism::Bearer
            } else {
                SecurityMechanism::Unsupported
            }
        }
        "apiKey" => {
            let name = string_value(scheme, "name")?;
            let name = name.as_str().unwrap();
            let location = string_value(scheme, "in")?;
            if location.as_str() == Some("header")
                && ["accept", "content-length", "host", "content-type"]
                    .iter()
                    .any(|h| name.eq_ignore_ascii_case(h))
            {
                return Ok(SecurityMechanism::Unsupported);
            }
            let location = ParameterLocation::parse(location.as_str().unwrap());
            // Swagger 2.0 defines keys in a query or a header. A scheme with another is one
            // this client cannot apply, and the operation's other alternatives stand.
            if edition == Edition::Swagger20
                && !matches!(
                    location,
                    Some(ParameterLocation::Query | ParameterLocation::Header)
                )
            {
                return Ok(SecurityMechanism::Unsupported);
            }
            location
                .filter(|l| !matches!(l, ParameterLocation::Path | ParameterLocation::QueryString))
                .ok_or_else(|| scheme.error(Code::InvalidDeclaration))?;
            SecurityMechanism::ApiKey
        }
        // The flows say how to obtain a token, and a supplied one needs none of them.
        "oauth2" => SecurityMechanism::OAuth2,
        // Nor does it need the discovery document.
        "openIdConnect" if edition != Edition::Swagger20 => SecurityMechanism::OpenIdConnect,
        "mutualTLS" if matches!(edition, Edition::OpenApi31 | Edition::OpenApi32) => {
            SecurityMechanism::MutualTls
        }
        _ => SecurityMechanism::Unsupported,
    })
}
fn describe_security(
    scheme: &Value,
    edition: Edition,
    work: &mut DescriptorWork<'_>,
) -> Result<SecurityScheme, Diagnostic> {
    work.entry(scheme)?;
    let mechanism = match security_mechanism(scheme, edition) {
        Ok(mechanism) => mechanism,
        Err(error) => {
            work.admit_diagnostic(scheme, &error)?;
            return Ok(SecurityScheme::Malformed { error });
        }
    };
    Ok(match mechanism {
        SecurityMechanism::Basic => SecurityScheme::Basic,
        SecurityMechanism::Bearer => SecurityScheme::Bearer {
            // A hint, so one of another type is none.
            format: string_value(scheme, "bearerFormat")
                .ok()
                .map(|format| work.text(&format, format.as_str().expect("checked string")))
                .transpose()?,
        },
        SecurityMechanism::ApiKey => SecurityScheme::ApiKey {
            name: work.required(scheme, "name")?,
            location: ParameterLocation::parse(string_value(scheme, "in")?.as_str().unwrap())
                .expect("validated mechanism"),
        },
        SecurityMechanism::OAuth2 => {
            let mut flows = vec![];
            let mut unreadable = vec![];
            visit_oauth_flows(
                |flow| {
                    let (name, value) = match flow {
                        Ok(flow) => flow,
                        Err(error) => {
                            work.entry(scheme)?;
                            work.admit_diagnostic(scheme, &error)?;
                            unreadable.push(error);
                            return Ok(());
                        }
                    };
                    work.entry(value)?;
                    let mut scopes = BTreeMap::new();
                    let source = value.get("scopes").expect("validated scopes");
                    for (name, description) in source.members().expect("validated scope map") {
                        work.entry(&description)?;
                        let name = work.text(&source, name)?;
                        let description = work.text(
                            &description,
                            description.as_str().expect("validated scope description"),
                        )?;
                        scopes.insert(name, description);
                    }
                    flows.push(OAuthFlowDescription {
                        flow: work.text(value, name)?,
                        authorization_url: work.optional(value, "authorizationUrl")?,
                        device_authorization_url: if edition == Edition::OpenApi32 {
                            work.optional(value, "deviceAuthorizationUrl")?
                        } else {
                            None
                        },
                        token_url: work.optional(value, "tokenUrl")?,
                        refresh_url: work.optional(value, "refreshUrl")?,
                        scopes,
                    });
                    Ok(())
                },
                scheme,
                edition,
            )?;
            SecurityScheme::OAuth2 { flows, unreadable }
        }
        SecurityMechanism::OpenIdConnect => SecurityScheme::OpenIdConnect {
            url: match string_value(scheme, "openIdConnectUrl") {
                Ok(url) => Ok(work.text(&url, url.as_str().expect("checked string"))?),
                Err(error) => {
                    work.admit_diagnostic(scheme, &error)?;
                    Err(error)
                }
            },
        },
        SecurityMechanism::MutualTls => SecurityScheme::MutualTls,
        SecurityMechanism::Unsupported => {
            let ty = string_value(scheme, "type")?;
            let type_name = if ty.as_str() == Some("http") && edition != Edition::Swagger20 {
                let mut mechanism = work.required(scheme, "scheme")?;
                mechanism.make_ascii_lowercase();
                let extra = 5;
                DescriptorWork::admit(
                    &mut work.usage.bytes,
                    extra,
                    work.limits.document_bytes,
                    LimitKind::DescriptorBytes,
                    scheme,
                )?;
                mechanism.insert_str(0, "http:");
                mechanism
            } else {
                work.text(&ty, ty.as_str().unwrap())?
            };
            SecurityScheme::Unsupported { type_name }
        }
    })
}
pub(crate) fn collection_delimiter(collection: &str) -> Option<&'static str> {
    match collection {
        "ssv" => Some(" "),
        "tsv" => Some("\t"),
        "pipes" => Some("|"),
        "csv" | "multi" => Some(","),
        _ => None,
    }
}
/// What a Swagger 2.0 array is written as, in order.
pub(crate) enum LegacyPart<'a> {
    Item(&'a Value),
    Separator(&'static str),
}
type LegacyWrite<'a> = dyn FnMut(LegacyPart<'_>) -> Result<(), Diagnostic> + 'a;
/// Join an array by its `collectionFormat`, an array inside it by that of the Items Object at
/// its depth (Swagger 2.0 §§6.4.9, 6.4.10). `outer` holds the separators around it.
pub(crate) fn join_legacy(
    array: &Value,
    declaration: &Value,
    separator: &'static str,
    outer: &mut Vec<&'static str>,
    write: &mut LegacyWrite<'_>,
) -> Result<(), Diagnostic> {
    let items = array
        .elements()
        .ok_or_else(|| array.error(Code::UnsupportedValue))?;
    // The two arrays would run together, whatever their items hold.
    if items.len() > 1 && outer.contains(&separator) {
        return Err(array
            .error(Code::UnsupportedValue)
            .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
    }
    outer.push(separator);
    for (index, item) in items.enumerate() {
        if index > 0 {
            write(LegacyPart::Separator(separator))?;
        }
        write_legacy_item(&item, declaration, outer, write)?;
    }
    outer.pop();
    Ok(())
}
/// Write one item of an array that `declaration` describes. An array is refused by `write`
/// unless the declaration's own items are arrays.
pub(crate) fn write_legacy_item(
    item: &Value,
    declaration: &Value,
    outer: &mut Vec<&'static str>,
    write: &mut LegacyWrite<'_>,
) -> Result<(), Diagnostic> {
    let nested = declaration.get("items").filter(|items| {
        item.kind() == ValueKind::Array
            && items
                .get("type")
                .is_some_and(|ty| ty.as_str() == Some("array"))
    });
    let Some(items) = nested else {
        return write(LegacyPart::Item(item));
    };
    // Only a parameter has the format `multi`.
    let separator = match items.get("collectionFormat") {
        None => ",",
        Some(format) => format
            .as_str()
            .filter(|format| *format != "multi")
            .and_then(collection_delimiter)
            .ok_or_else(|| items.error(Code::InvalidDeclaration))?,
    };
    if item.elements().is_some_and(|items| items.len() == 0) {
        return Err(item.error(Code::UnsupportedValue));
    }
    join_legacy(item, &items, separator, outer, write)
}
fn serialize_legacy(v: &Value, parameter: &Parameter) -> Result<Serialized, Diagnostic> {
    let encode = |text: &str| {
        if parameter.location == ParameterLocation::Header {
            text.to_owned()
        } else {
            uri::encode(text)
        }
    };
    let name = encode(&parameter.name);
    let value = if let Some(items) = v.elements() {
        let collection = parameter
            .collection
            .as_deref()
            .ok_or_else(|| v.error(Code::UnsupportedValue))?;
        if items.len() == 0 {
            return Err(v.error(Code::UnsupportedValue));
        }
        let mut text = String::new();
        let mut write = |part: LegacyPart<'_>| {
            match part {
                LegacyPart::Item(item) => text.push_str(&encode(&scalar(item)?)),
                LegacyPart::Separator(",") => text.push(','),
                LegacyPart::Separator(separator) => text.push_str(&encode(separator)),
            }
            Ok(())
        };
        if collection == "multi" {
            // One item. More are pairs of their own.
            for item in items {
                write_legacy_item(&item, &parameter.node, &mut Vec::new(), &mut write)?;
            }
        } else {
            let separator = collection_delimiter(collection).expect("declared collection format");
            join_legacy(v, &parameter.node, separator, &mut Vec::new(), &mut write)?;
        }
        text
    } else {
        encode(&scalar(v)?)
    };
    let pairs = vec![(name, value.clone())];
    Ok(Serialized { value, pairs })
}
impl Operation {
    /// Inspect effective parameters, their array formats and matching API key schemes.
    ///
    /// The list can include header declarations OpenAPI ignores. Check
    /// [Parameter::unsupported_reason] before offering or supplying a value.
    ///
    /// Unsupported editions and invalid parameter declarations refuse; raw inspection remains.
    /// The owned sequence preserves effective order and each parameter's source owners.
    pub fn parameters(&self) -> Result<Vec<Parameter>, Diagnostic> {
        self.compiled(&crate::Cancellation::default())
            .and_then(|compiled| {
                let mut parameters = compiled.parameters.to_vec();
                self.inspect_parameter_formats(&mut parameters, &crate::Cancellation::default())?;
                Ok(parameters)
            })
            .map_err(|e| e.bind_graph(&self.store))
    }
    fn parameter_declarations(
        &self,
        fixed_names: &HashSet<String>,
        work: &mut DescriptorWork<'_>,
    ) -> Result<Vec<Parameter>, Diagnostic> {
        let node = self.value();
        let edition = self.store.edition.clone()?;
        if matches!(self.method(), Method::Query | Method::Extension(_))
            && edition != Edition::OpenApi32
            || self.method() == Method::Trace && edition == Edition::Swagger20
        {
            return Err(node.error(Code::InvalidDeclaration));
        }
        if let Some(e) = &self.record().path_error {
            return Err(e.clone());
        }
        if node.kind() != ValueKind::Object {
            return Err(node.error(Code::InvalidDeclaration));
        }
        let (path, key_query) = crate::paths_key::components(self.path());
        // One pass over the key, so each parameter's lookup is constant work.
        let empty_fixed = if edition == Edition::Swagger20 {
            crate::paths_key::empty_fixed_names(key_query)
        } else {
            HashSet::new()
        };
        let mut parameters: Vec<Parameter> = vec![];
        for resolved in self.effective_parameter_references(work)? {
            let p = resolved.target.clone();
            work.declaration(&p)?;
            if edition == Edition::Swagger20
                && p.get("in")
                    .is_some_and(|v| matches!(v.as_str(), Some("body" | "formData")))
            {
                continue;
            }
            let name = work.required(&p, "name")?;
            let location = ParameterLocation::parse(&work.required(&p, "in")?)
                .ok_or_else(|| p.error(Code::UnsupportedParameter))?;
            let query_form = if location == ParameterLocation::QueryString {
                if edition != Edition::OpenApi32
                    || ["schema", "style", "explode", "allowReserved"]
                        .iter()
                        .any(|key| p.get(key).is_some())
                {
                    return Err(p.error(Code::InvalidDeclaration));
                }
                let content = p
                    .get("content")
                    .ok_or_else(|| p.error(Code::InvalidDeclaration))?;
                let mut entries = content
                    .members()
                    .ok_or_else(|| content.error(Code::InvalidDeclaration))?;
                if entries.len() != 1 {
                    return Err(content.error(Code::InvalidDeclaration));
                }
                let (key, value) = entries.next().unwrap();
                // Any other type is read below, as for each parameter with `content`.
                let media = parse_media(key, true)?;
                if media.essence == "application/x-www-form-urlencoded" {
                    Some(Box::new(self.media_declaration(key, value, work)?))
                } else {
                    None
                }
            } else {
                None
            };
            let ignored = edition != Edition::Swagger20
                && location == ParameterLocation::Header
                && ["accept", "content-type", "authorization"]
                    .iter()
                    .any(|n| name.eq_ignore_ascii_case(n));
            let required = !ignored && bool_field(&p, "required", false)?;
            if location == ParameterLocation::Path {
                if !required {
                    return Err(p.error(Code::InvalidDeclaration));
                }
                let mut found = false;
                for (index, _) in path.match_indices('{') {
                    work.step(&p)?;
                    if path[index + 1..]
                        .strip_prefix(&name)
                        .is_some_and(|tail| tail.starts_with('}'))
                    {
                        found = true;
                        break;
                    }
                }
                if !found && !key_query.contains(&format!("{{{name}}}")) {
                    return Err(p.error(Code::InvalidDeclaration));
                }
            }
            let (
                explode,
                style_kind,
                reserved,
                unsupported,
                collection,
                schema_context,
                content_codec,
            ) = if ignored {
                (
                    false,
                    crate::style::Style::Simple,
                    false,
                    Some(&DiagnosticReason::IgnoredHeaderParameter),
                    None,
                    None,
                    None,
                )
            } else if edition == Edition::Swagger20 {
                if location == ParameterLocation::Cookie {
                    return Err(p.error(Code::InvalidDeclaration));
                }
                let ty = p.get("type");
                let ty = ty.as_ref().and_then(Value::as_str).unwrap_or_default();
                let typed = matches!(ty, "string" | "number" | "integer" | "boolean" | "array");
                // A `file` is known, and belongs in formData. Without a type, only a value
                // cannot be sent, as for an OpenAPI 3.x parameter without a schema.
                if !typed && (required || ty == "file") {
                    return Err(p.error(Code::InvalidDeclaration));
                }
                let collection = if ty == "array" {
                    if p.get("items").is_none() {
                        return Err(p.error(Code::InvalidDeclaration));
                    }
                    let format = work
                        .optional(&p, "collectionFormat")?
                        .map_or_else(|| work.text(&p, "csv"), Ok)?;
                    if !matches!(format.as_str(), "csv" | "ssv" | "tsv" | "pipes" | "multi")
                        || format == "multi" && location != ParameterLocation::Query
                    {
                        return Err(p.error(Code::InvalidDeclaration));
                    }
                    Some(format)
                } else {
                    None
                };
                (
                    false,
                    crate::style::Style::Form,
                    false,
                    (!typed).then_some(&DiagnosticReason::MissingParameterValueDescription),
                    collection,
                    Some(self.schema_description(p.clone(), work)?),
                    None,
                )
            } else if query_form.is_some() {
                (
                    false,
                    crate::style::Style::Form,
                    false,
                    None,
                    None,
                    None,
                    None,
                )
            } else if let Some(content) = p.get("content") {
                if p.get("schema").is_some() {
                    return Err(p.error(Code::InvalidDeclaration));
                }
                if content.members().is_none_or(|members| members.len() != 1) {
                    return Err(content.error(Code::InvalidDeclaration));
                }
                let (media_type, authored) = content.members().unwrap().next().unwrap();
                let media_type = work.text(&authored, media_type)?;
                let parsed = parse_media(&media_type, true)
                    .map_err(|_| authored.error(Code::InvalidDeclaration))?;
                // A range names no one media type, but a parameter holds text, so these
                // two are read as text/plain.
                let text = matches!(parsed.essence.as_str(), "*/*" | "text/*")
                    && parsed.parameters().next().is_none();
                if parsed.essence.contains('*') && !text {
                    return Err(authored.error(Code::InvalidDeclaration));
                }
                self.resolve_media(&authored, work)?;
                let codec = content_codec(&parsed, text, edition, location);
                (
                    false,
                    crate::style::Style::Simple,
                    false,
                    codec
                        .is_none()
                        .then_some(&DiagnosticReason::UnsupportedStyleCombination),
                    None,
                    None, // schema() describes the parameter schema, never content schemas.
                    codec,
                )
            } else if let Some(schema) = p.get("schema") {
                let style = work.optional(&p, "style")?.map_or_else(
                    || {
                        work.text(&p, {
                            if matches!(
                                location,
                                ParameterLocation::Path | ParameterLocation::Header
                            ) {
                                "simple"
                            } else {
                                "form"
                            }
                        })
                    },
                    Ok,
                )?;
                let style_kind = match (style.as_str(), location) {
                    ("simple", ParameterLocation::Path | ParameterLocation::Header) => {
                        Some(crate::style::Style::Simple)
                    }
                    ("form", ParameterLocation::Query | ParameterLocation::Cookie) => {
                        Some(crate::style::Style::Form)
                    }
                    ("cookie", ParameterLocation::Cookie) if edition == Edition::OpenApi32 => {
                        Some(crate::style::Style::Form)
                    }
                    ("deepObject", ParameterLocation::Query) => {
                        Some(crate::style::Style::DeepObject)
                    }
                    ("label", ParameterLocation::Path) => Some(crate::style::Style::Label),
                    ("matrix", ParameterLocation::Path) => Some(crate::style::Style::Matrix),
                    ("spaceDelimited", ParameterLocation::Query) => {
                        Some(crate::style::Style::SpaceDelimited)
                    }
                    ("pipeDelimited", ParameterLocation::Query) => {
                        Some(crate::style::Style::PipeDelimited)
                    }
                    _ => None,
                };
                let deep = style_kind == Some(crate::style::Style::DeepObject);
                let explode =
                    bool_field(&p, "explode", matches!(style.as_str(), "form" | "cookie"))?;
                if edition == Edition::OpenApi32
                    && location == ParameterLocation::Cookie
                    && matches!(style.as_str(), "form" | "cookie")
                    && let Some(authored) = p.get("explode")
                    && authored.as_bool() == Some(false)
                {
                    return Err(authored
                        .error(Code::InvalidDeclaration)
                        .reasoned(DiagnosticReason::UnsupportedStyleCombination));
                }
                (
                    deep || explode,
                    style_kind.unwrap_or(crate::style::Style::Form),
                    bool_field(&p, "allowReserved", false)?
                        && (location == ParameterLocation::Query
                            || edition == Edition::OpenApi32
                                && matches!(
                                    location,
                                    ParameterLocation::Path | ParameterLocation::Cookie
                                )),
                    style_kind
                        .is_none()
                        .then_some(&DiagnosticReason::UnsupportedStyleCombination),
                    None,
                    Some(self.schema_description(schema, work)?),
                    None,
                )
            } else {
                if required {
                    return Err(p.error(Code::InvalidDeclaration));
                }
                (
                    false,
                    crate::style::Style::Form,
                    false,
                    Some(&DiagnosticReason::MissingParameterValueDescription),
                    None,
                    None,
                    None,
                )
            };
            work.entry(&p)?;
            let param = Parameter {
                api_keys: Vec::new(),
                form_keys: Default::default(),
                array_formats: crate::array_format::NONE,
                resolved,
                node: p.clone(),
                query_form,
                fixed: location == ParameterLocation::Query && fixed_names.contains(&name),
                fixed_empty: location == ParameterLocation::Query && empty_fixed.contains(&name),
                name: work.text(&p, &name)?,
                location,
                required,
                explode,
                style: style_kind,
                reserved,
                only_objects: edition == Edition::OpenApi32
                    && style_kind == crate::style::Style::DeepObject,
                unsupported,
                content: content_codec,
                has_content: !ignored
                    && edition != Edition::Swagger20
                    && p.get("content").is_some(),
                collection,
                schema_context,
            };
            // The effective reference list has already merged all identities.
            parameters.push(param);
        }
        if parameters
            .iter()
            .any(|p| p.location == ParameterLocation::QueryString)
            && parameters
                .iter()
                .filter(|p| {
                    matches!(
                        p.location,
                        ParameterLocation::Query | ParameterLocation::QueryString
                    )
                })
                .count()
                != 1
        {
            return Err(self.value().error(Code::InvalidDeclaration));
        }
        if !parameters.is_empty()
            && let Some(security) = self.inspect().security
        {
            let root = self.store.json.root();
            let fields: FieldIndex = parameters
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.unsupported.is_none()
                        && matches!(
                            p.location,
                            ParameterLocation::Query
                                | ParameterLocation::Cookie
                                | ParameterLocation::Header
                        )
                })
                .map(|(i, p)| (field_identity(p.location, &p.name), i))
                .collect();
            let mut seen = HashSet::new();
            let cancel = crate::Cancellation::default();
            let mut facts = crate::schema_facts::FactWork::new(
                work.limits,
                work.cancellation.unwrap_or(&cancel),
            );
            for choice in security.elements().into_iter().flatten() {
                for (name, scopes) in choice.members().into_iter().flatten() {
                    work.step(&choice)?;
                    if !seen.insert(name.to_owned()) {
                        continue;
                    }
                    let scheme = security_source(&self.store.graph, &root, name, &scopes).and_then(
                        |source| {
                            source
                                .map(|s| {
                                    work.resolve(
                                        &self.store.graph,
                                        &s,
                                        ReferenceKind::SecurityScheme,
                                    )
                                })
                                .transpose()
                        },
                    );
                    let scheme = match scheme {
                        Ok(Some(s)) => s.target,
                        Err(e) if matches!(e.code(), Code::Limit | Code::Cancelled) => {
                            return Err(e);
                        }
                        _ => continue,
                    };
                    if credential_form(&root, name) != "key" {
                        let field = field_identity(ParameterLocation::Header, "Authorization");
                        if let Some(&i) = fields.get(&field) {
                            parameters[i].api_keys.push(work.text(&scheme, name)?);
                        }
                        continue;
                    }
                    if scheme
                        .get("type")
                        .is_some_and(|v| v.as_str() == Some("apiKey"))
                        && let Some(location) = scheme
                            .get("in")
                            .and_then(|v| ParameterLocation::parse(v.as_str()?))
                        && let Some(key) = scheme.get("name")
                        && let Some(key) = key.as_str()
                        && cookie_name(key)
                    {
                        if let Some(&i) = fields.get(&field_identity(location, key)) {
                            parameters[i].api_keys.push(work.text(&scheme, name)?);
                        } else if location == ParameterLocation::Query
                            && !fixed_names.contains(key)
                            && let Some(p) = parameters.iter_mut().find(|p| p.query_form.is_some())
                            && crate::form::composition::declares_property(
                                &self.store.graph,
                                p.query_form.as_ref().unwrap(),
                                key,
                                &mut facts,
                            )?
                        {
                            let schemes = p.form_keys.entry(key.to_owned()).or_default();
                            schemes.push(work.text(&scheme, name)?);
                        }
                    }
                }
            }
            for p in &mut parameters {
                sort_names(&mut p.api_keys);
                p.form_keys.values_mut().for_each(|names| sort_names(names));
            }
        }
        Ok(parameters)
    }
    fn compile(&self, cancellation: &crate::Cancellation) -> Result<Arc<Compiled>, Diagnostic> {
        let mut work = DescriptorWork::with_cancellation(&self.store.limits, cancellation);
        let (path, query) = crate::paths_key::components(self.path());
        let fixed_names = crate::paths_key::fixed_names(query);
        let parameters = self.parameter_declarations(&fixed_names, &mut work)?;
        work.checkpoint()?;
        if !crate::paths_key::valid_template(
            self.path(),
            self.store.edition == Ok(Edition::OpenApi32),
        ) {
            return Err(self.value().error(Code::InvalidDeclaration));
        }
        Ok(Arc::new(Compiled {
            fixed_names,
            default_target: OnceLock::new(),
            path: crate::paths_key::literal(path, false, self.store.limits.target_bytes)?,
            query: query.to_owned(),
            parameters: parameters.into(),
            usage: work.usage,
            request: OnceLock::new(),
        }))
    }
    fn compiled(&self, cancellation: &crate::Cancellation) -> Result<Arc<Compiled>, Diagnostic> {
        cancellation.check()?;
        let record = self.record();
        if let Some(c) = record.compiled.get() {
            return c.clone();
        }
        let can_cache = *record.cache_slot.get_or_init(|| {
            self.store
                .cached
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < self.store.limits.cached_operations).then_some(n + 1)
                })
                .is_ok()
        });
        // Compile outside OnceLock initialization: another caller's work must
        // neither delay this caller's cancellation nor cache its Cancelled error.
        let result = self.compile(cancellation);
        cancellation.check()?;
        if can_cache && !matches!(&result, Err(e) if e.code() == Code::Cancelled) {
            let _ = record.compiled.set(result);
            record.compiled.get().expect("published parameters").clone()
        } else {
            result
        }
    }
    fn request_declarations<'a>(
        &self,
        compiled: &'a Compiled,
        cancellation: &crate::Cancellation,
    ) -> Result<&'a RequestDeclarations, Diagnostic> {
        cancellation.check()?;
        if compiled.request.get().is_none() {
            // Continue the same aggregate admission even when parameters were
            // previously compiled by inspection alone.
            let mut work = DescriptorWork::with_cancellation(&self.store.limits, cancellation);
            work.usage = compiled.usage;
            let result: Result<_, Diagnostic> = (|| {
                let body = self.body_description(&mut work)?;
                let mut responses = vec![];
                for (key, value) in self.response_declarations(&mut work, None)? {
                    work.entry(&value.target)?;
                    responses.push((key, value.target));
                }
                work.checkpoint()?;
                Ok(RequestDeclarations {
                    body,
                    responses,
                    accept: OnceLock::new(),
                })
            })();
            cancellation.check()?;
            if let Err(e) = &result
                && e.code() == Code::Cancelled
            {
                return Err(e.clone());
            }
            let _ = compiled.request.set(result);
        }
        compiled
            .request
            .get()
            .expect("published request declarations")
            .as_ref()
            .map_err(Clone::clone)
    }
    /// Build the Accept field for a concrete success media type and the status
    /// codes whose error representations the caller wants to negotiate.
    /// In OpenAPI 3.2, explicitly selecting text/event-stream may use concrete
    /// declarations. This does not offer SSE automatically or validate payloads.
    /// A matching wildcard alone still allows an Accept header and says nothing
    /// about the framing or schemas of a response.
    /// In Swagger 2.0 this uses the effective produces list. None requests
    /// all declared ranges for responses that can have bodies. Supplying a
    /// type requires a matching success representation. This explicit choice
    /// leaves ordinary request preparation unchanged.
    pub fn accept(
        &self,
        media: Option<&str>,
        failure_statuses: &[u16],
    ) -> Result<Option<Header>, Diagnostic> {
        let cancel = crate::Cancellation::default();
        let compiled = self.compiled(&cancel)?;
        let declarations = self.request_declarations(&compiled, &cancel)?;
        if self.store.edition == Ok(Edition::Swagger20) {
            swagger_accept(self, &declarations.responses, media, failure_statuses)
        } else {
            accept_header(self, &declarations.responses, media, failure_statuses)
        }
        .map_err(|e| e.bind_graph(&self.store))
    }
    /// Prepare supported parameters, body and scoped credentials into a finite immutable request.
    /// Inspection remains usable when preparation returns a located refusal.
    #[cfg(test)]
    pub(crate) fn prepare(&self, input: &Input) -> Result<PreparedRequest, Diagnostic> {
        self.prepare_with_cancellation(input, &crate::Cancellation::default())
    }
    /// Prepare with cancellation checkpoints in owned work; no remote effects occur.
    pub(crate) fn prepare_with_cancellation(
        &self,
        input: &Input,
        cancellation: &crate::Cancellation,
    ) -> Result<PreparedRequest, Diagnostic> {
        self.prepare_admitted(input, AdmittedBody::from(&input.body), cancellation)
    }
    pub(crate) fn prepare_admitted(
        &self,
        input: &Input,
        body: AdmittedBody<'_>,
        cancellation: &crate::Cancellation,
    ) -> Result<PreparedRequest, Diagnostic> {
        self.prepare_inner(input, body, cancellation)
            .map_err(|mut e| {
                if e.location.is_none() && e.context().is_none() {
                    e = e.contextual(DiagnosticContext::PreparedRequest);
                }
                e.bind_graph(&self.store)
            })
    }
    fn prepare_inner(
        &self,
        input: &Input,
        body: AdmittedBody<'_>,
        cancellation: &crate::Cancellation,
    ) -> Result<PreparedRequest, Diagnostic> {
        cancellation.check()?;
        let compiled = self.compiled(cancellation)?;
        let declarations = self.request_declarations(&compiled, cancellation)?;
        admit_input(input, &self.store.limits)?;
        if let AdmittedBody::Form(fields) = body {
            crate::form::admit_ready(fields, &self.store.limits, cancellation)?;
        }
        if let AdmittedBody::List(list) = body {
            list.admit(&self.store.limits, cancellation)?;
        }
        let root = self.store.json.root();
        let desc = self.inspect();
        let limits = self.store.limits.clone();
        let mut target = if input.selection.server.is_none()
            && input.selection.base_url.is_none()
            && input.selection.variables.is_empty()
        {
            compiled
                .default_target
                .get_or_init(|| self.choose_target(&Selection::default()))
                .clone()
        } else {
            self.choose_target(&input.selection)
        }
        .map_err(|e| e.election(SelectionKind::Server, input.selection.server, None))?;
        let security =
            |e: Diagnostic| e.election(SelectionKind::Security, input.selection.security, None);
        let election = elect_security(&root, desc.security.as_ref(), input.selection.security);
        let alternative = election.as_ref().ok().and_then(Option::as_ref);
        let mut shared = FieldIndex::new();
        let mut keys = Vec::new();
        // API key fields that a literal pair of the Paths key supplies. The description publishes
        // that value, so it satisfies the scheme but is no applied credential.
        let mut published = HashSet::new();
        let elected = |n: &str| alternative.as_ref().is_some_and(|a| a.get(n).is_some());
        // Electing an alternative can fill a parameter that shares a login's field, so an
        // election still to make, or one that fails, is what such a parameter lacks first.
        let unfilled = |p: &Parameter| match &election {
            Err(error) if !p.api_keys.is_empty() => security(error.clone()),
            _ => p.node.error(Code::MissingInput),
        };
        let mut record = |location, name: &str, scheme: &str, origins, carrier| {
            shared.insert(field_identity(location, name), keys.len());
            keys.push(AppliedCredential {
                scheme: scheme.into(),
                origins,
                carrier,
            });
        };
        let mut origin = None;
        let mut path = compiled.path.clone();
        if path.len() > limits.target_bytes {
            return Err(Diagnostic::limited(
                LimitKind::TargetBytes,
                limits.target_bytes,
                path.len(),
            )
            .contextual(DiagnosticContext::PreparedRequest));
        }
        let mut headers = input.headers.clone();
        let mut query: Vec<(String, String)> = vec![];
        let mut cookies: Vec<(String, String)> = vec![];
        let mut used = HashSet::new();
        let mut parameter_target_bytes = 0usize;
        let mut parameter_header_bytes = 0usize;
        let mut whole_present = false;
        let mut whole_content = None;
        let mut required_length = false;
        let mut content_type = None;
        let mut coding = None;
        let mut placed = Vec::new();
        for (pi, p) in compiled.parameters.iter().enumerate() {
            cancellation.check()?;
            if let Some(media) = p.query_form.as_ref() {
                if let Some((name, fields)) = &input.whole_query {
                    if &p.name != name {
                        return Err(p.node.error(Code::InvalidSelection));
                    }
                    crate::form::admit_ready(fields, &limits, cancellation)?;
                    whole_present = true;
                    let mut bounds = limits.clone();
                    bounds.body_bytes = bounds.body_bytes.min(bounds.target_bytes);
                    let mut work = crate::form::Work::new(&self.store.graph, &bounds, cancellation);
                    let mut write = |fields: &[crate::form::ReadyField<'_>], credential| {
                        let (wire, _) = crate::form::encode(
                            fields,
                            media,
                            &media.media_type,
                            Edition::OpenApi32,
                            &mut work,
                        )
                        .map_err(|error| error.in_query_form(credential))?;
                        let text = std::str::from_utf8(&wire).expect("form encoding is UTF-8");
                        Ok::<_, Diagnostic>(
                            text.split_terminator('&')
                                .map(|pair| {
                                    let (name, value) =
                                        pair.split_once('=').expect("form pair has a separator");
                                    (name.to_owned(), value.to_owned())
                                })
                                .collect(),
                        )
                    };
                    let mut fields = std::borrow::Cow::Borrowed(fields.as_slice());
                    for (name, schemes) in &p.form_keys {
                        let given = fields.iter().position(|f| f.name == *name);
                        let mut pairs: Vec<_> =
                            given.map_or(Ok(vec![]), |i| write(&fields[i..=i], false))?;
                        let mut key = (schemes[0].as_str(), vec![uri::origin(&target)?]);
                        if pairs.is_empty() {
                            if !schemes.iter().any(|n| elected(n)) {
                                continue;
                            }
                            let (scheme, text, origins) =
                                granted(schemes, &elected, &key.1[0], input, (&root, &p.node))?;
                            let value = crate::serializable::admit(
                                &text,
                                limits.clone(),
                                cancellation,
                                false,
                            )?;
                            let field = crate::form::FormField::exact(name.clone(), value)
                                .named_properties()
                                .lower(&mut |v| v, cancellation)?;
                            pairs = write(std::slice::from_ref(&field), true)?;
                            let fields = fields.to_mut();
                            fields.push(field);
                            key = (scheme, origins);
                        }
                        let carrier = Carrier::Query { pairs };
                        record(ParameterLocation::Query, name, key.0, key.1, carrier);
                    }
                    fields
                        .to_mut()
                        .sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
                    query.extend(write(&fields, false)?);
                } else if p.required {
                    return Err(p.node.error(Code::MissingInput));
                }
                continue;
            }
            let values: Vec<_> = input
                .parameters
                .iter()
                .enumerate()
                .filter(|(_, v)| {
                    v.location == p.location && same_name(&v.name, &p.name, p.location)
                })
                .collect();
            if self.store.edition != Ok(Edition::Swagger20)
                && p.required
                && p.location == ParameterLocation::Header
                && values.is_empty()
            {
                if p.name.eq_ignore_ascii_case("content-length") {
                    required_length = true;
                    continue;
                }
                if p.name.eq_ignore_ascii_case("accept-encoding") {
                    continue;
                }
            }
            // Swagger 2.0 lets a header parameter be named Content-Type (§6.4.9). The media
            // type of the content fills a required one, which has no value without content.
            if self.store.edition == Ok(Edition::Swagger20)
                && p.required
                && p.location == ParameterLocation::Header
                && values.is_empty()
                && p.name.eq_ignore_ascii_case("content-type")
            {
                content_type = Some(p);
                continue;
            }
            let key_name = p
                .api_keys
                .iter()
                .find(|n| elected(n))
                .or(p.api_keys.first());
            let key_origin = if key_name.is_some() {
                if origin.is_none() {
                    origin = Some(uri::origin(&target)?);
                }
                origin.as_deref().unwrap()
            } else {
                ""
            };
            if p.fixed {
                if !values.is_empty() {
                    return Err(p.node.error(Code::InvalidSelection));
                }
                // Swagger 2.0 §6.4.9 also governs a literal pair supplying this
                // parameter, as in the check below. No caller entry supplied the
                // value, so the refusal has no parameter context.
                if p.fixed_empty && !bool_field(&p.node, "allowEmptyValue", false)? {
                    return Err(p.node.error(Code::UnsupportedValue));
                }
                if key_name.is_some() {
                    published.insert(field_identity(p.location, &p.name));
                }
                continue;
            }
            if values.len() > 1 {
                let (index, value) = values[1];
                return Err(p
                    .node
                    .error(Code::InvalidSelection)
                    .reasoned(DiagnosticReason::DuplicateParameter)
                    .contextual(parameter_context(index, value)));
            }
            let supplied = values.first().copied();
            if let Some((i, _)) = supplied {
                used.insert(i);
            }
            let mut grant = None;
            let fallback;
            // Swagger 2.0 has no undefined value: one that cannot be sent is refused, and no
            // credential takes its place.
            let undefined_value = supplied.is_none_or(|(_, v)| {
                self.store.edition != Ok(Edition::Swagger20)
                    && p.content.is_none()
                    && matches!(&v.value, ParameterValue::Logical(value)
                        if crate::array_format::undefined(value, p.config()))
            });
            // A required parameter elects no login: only an elected scheme's credential fills it.
            let (index, value) = if undefined_value && key_name.is_some_and(|key| elected(key)) {
                let (name, text, origins) =
                    granted(&p.api_keys, &elected, key_origin, input, (&root, &p.node))?;
                grant = Some((name, origins));
                fallback = ParameterInput {
                    location: p.location,
                    name: p.name.clone(),
                    sensitive: true,
                    format: None,
                    value: ParameterValue::Logical(crate::serializable::admit(
                        &text,
                        limits.clone(),
                        cancellation,
                        false,
                    )?),
                };
                (pi, &fallback)
            } else if let Some(value) = supplied {
                value
            } else if p.required {
                return Err(unfilled(p));
            } else {
                continue;
            };
            let logical = matches!(value.value, ParameterValue::Logical(_));
            if !logical && !p.has_content && p.unsupported.is_none() {
                return Err(p
                    .node
                    .error(Code::InvalidSelection)
                    .contextual(parameter_context(index, value)));
            }
            if let Some(reason) = p.unsupported_reason()
                && (logical || !p.has_content)
            {
                return Err(p
                    .node
                    .error(Code::UnsupportedParameter)
                    .reasoned(reason.clone())
                    .contextual(parameter_context(index, value)));
            }
            // RFC 6570 §2.3: null, an empty array and an empty object are undefined,
            // and an expansion leaves an undefined variable out (§3.2.1), as OAS 3.1.2
            // Appendix C.4.3 shows for an empty object. Such a value sends nothing, so
            // a required parameter given one cannot be sent. A content parameter's
            // value is its media type's representation, whatever the value, and Swagger
            // 2.0 parameters do not expand by RFC 6570.
            if grant.is_none() && undefined_value {
                if p.required {
                    let error = unfilled(p);
                    return Err(if error.code() == Code::MissingInput {
                        error.contextual(parameter_context(index, value))
                    } else {
                        error
                    });
                }
                continue;
            }
            if value.format.is_some()
                && self
                    .parameter_formats(
                        p,
                        &mut crate::schema_facts::FactWork::new(&limits, cancellation),
                    )?
                    .formats
                    .is_empty()
            {
                return Err(p.node.error(Code::InvalidSelection));
            }
            // Only repeated pairs expand the name. A single pair may be
            // placed under a shorter Paths key alias, so its declared name
            // need not count against the final request target.
            let repeated = |value: &Value| {
                p.collection.as_deref() == Some("multi")
                    && value.elements().is_some_and(|items| items.len() > 1)
            };
            let bytes = if matches!(
                p.location,
                ParameterLocation::Header | ParameterLocation::Cookie
            ) {
                &mut parameter_header_bytes
            } else {
                &mut parameter_target_bytes
            };
            let scalar = match &value.value {
                ParameterValue::Logical(value)
                    if self.store.edition == Ok(Edition::Swagger20) && !repeated(value) =>
                {
                    serialize_legacy(value, p)
                }
                ParameterValue::Logical(logical) => {
                    serialize_style(logical, value.format, p, &limits, cancellation, bytes)
                }
                ParameterValue::Serialized(content) => {
                    serialize_content(content, p, &limits, cancellation, bytes)
                }
                ParameterValue::Encoded(query) => {
                    encoded_query(query, p, &limits, cancellation, bytes)
                }
            }
            .map_err(|e| e.contextual(parameter_context(index, value)))?;
            // Swagger 2.0 §6.4.9 permits an empty query parameter only when
            // allowEmptyValue is true. Each emitted pair counts, so one empty multi
            // item needs it, and a joined value needs it only when the whole join is
            // empty. A credential supplied through the parameter counts too. Its
            // refusal names the scheme, as no caller parameter entry supplied it.
            if self.store.edition == Ok(Edition::Swagger20)
                && p.location == ParameterLocation::Query
                && scalar.pairs.iter().any(|(_, v)| v.is_empty())
                && !bool_field(&p.node, "allowEmptyValue", false)?
            {
                let error = p.node.error(Code::UnsupportedValue);
                return Err(match &grant {
                    Some((scheme, _)) => error.contextual(DiagnosticContext::Credential {
                        scheme: (*scheme).into(),
                    }),
                    None => error.contextual(parameter_context(index, value)),
                });
            }
            if let Some(name) = key_name {
                let carrier = match p.location {
                    ParameterLocation::Header => {
                        if headers
                            .iter()
                            .any(|h| h.name().eq_ignore_ascii_case(&p.name))
                        {
                            return Err(p.node.error(Code::CredentialCollision));
                        }
                        Some(Carrier::Header(p.name.clone()))
                    }
                    ParameterLocation::Cookie if scalar.pairs.iter().any(|(n, _)| n == &p.name) => {
                        Some(Carrier::Cookie)
                    }
                    ParameterLocation::Query => {
                        let pairs: Vec<_> = scalar
                            .pairs
                            .iter()
                            .filter(|(n, _)| {
                                let name = decode_query(n).unwrap_or_default();
                                name.strip_prefix(p.name())
                                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('['))
                            })
                            .cloned()
                            .collect();
                        (!pairs.is_empty()).then_some(Carrier::Query { pairs })
                    }
                    _ => None,
                };
                if let Some(carrier) = carrier {
                    let (scheme, origins) =
                        grant.unwrap_or_else(|| (name, vec![key_origin.into()]));
                    record(p.location, &p.name, scheme, origins, carrier);
                }
            }
            let in_query = !compiled.query.is_empty()
                && compiled.query.contains(&format!("{{{}}}", p.name))
                && matches!(
                    p.location,
                    ParameterLocation::Query | ParameterLocation::Path
                );
            if in_query && p.location == ParameterLocation::Query {
                placed.push((pi, scalar));
                continue;
            }
            match p.location {
                ParameterLocation::Path => {
                    let marker = format!("{{{}}}", p.name);
                    let count = path.matches(&marker).count();
                    if count != 0
                        && scalar.value.is_empty()
                        && self.store.edition != Ok(Edition::Swagger20)
                    {
                        return Err(Diagnostic::new(Code::InvalidDestination));
                    }
                    let extra = scalar.value.len().saturating_sub(marker.len());
                    if count
                        .checked_mul(extra)
                        .and_then(|n| n.checked_add(path.len()))
                        .is_none_or(|n| n > limits.target_bytes)
                    {
                        return Err(Diagnostic::limited(
                            LimitKind::TargetBytes,
                            limits.target_bytes,
                            path.len().saturating_add(count.saturating_mul(extra)),
                        )
                        .contextual(parameter_context(index, value)));
                    }
                    // String::replace can grow geometrically when a large
                    // replacement is followed by a small suffix. Admit the whole
                    // result above, then allocate its exact completed length.
                    if count != 0 {
                        let size = path.len() - count * marker.len() + count * scalar.value.len();
                        path =
                            replace_path_marker(&path, &marker, &scalar.value, size, cancellation)
                                .map_err(|e| e.contextual(parameter_context(index, value)))?;
                    }
                    if in_query {
                        placed.push((pi, scalar));
                    }
                }
                ParameterLocation::Header => {
                    let sensitive = value.sensitive
                        || key_name.is_some()
                        || p.name.eq_ignore_ascii_case("cookie");
                    headers.push(if sensitive {
                        Header::sensitive(&p.name, scalar.value.as_bytes())
                    } else {
                        Header::new(&p.name, scalar.value.as_bytes())
                    });
                    if p.name.eq_ignore_ascii_case("content-encoding") {
                        coding = Some((parameter_context(index, value), scalar.value));
                    }
                }
                ParameterLocation::Query => query.extend(scalar.pairs),
                ParameterLocation::QueryString => whole_content = Some(scalar.value),
                ParameterLocation::Cookie => cookies.extend(scalar.pairs),
            }
        }
        let mut bare = Vec::new();
        if !compiled.query.is_empty() {
            let (mut prefix, no_equal) = crate::paths_key::expand(
                &compiled.query,
                &compiled.parameters,
                &placed,
                limits.target_bytes,
                |i, pair| {
                    let p = &compiled.parameters[i];
                    if !p.api_keys.is_empty()
                        && let Some(&index) = shared.get(&field_identity(p.location, &p.name))
                        && let Carrier::Query { pairs } = &mut keys[index].carrier
                    {
                        pairs.push(pair.clone());
                    }
                },
            )?;
            bare = no_equal;
            prefix.append(&mut query);
            query = prefix;
        }
        if input.whole_query.is_some() && !whole_present {
            return Err(Diagnostic::new(Code::InvalidSelection)
                .reasoned(DiagnosticReason::UnknownParameter));
        }
        if used.len() != input.parameters.len() {
            let (index, value) = input
                .parameters
                .iter()
                .enumerate()
                .find(|(i, _)| !used.contains(i))
                .expect("unused input");
            return Err(Diagnostic::new(Code::InvalidSelection)
                .reasoned(DiagnosticReason::UnknownParameter)
                .contextual(parameter_context(index, value)));
        }
        if path.contains(['{', '}']) {
            return Err(self.value().error(Code::MissingInput));
        }
        // Preparation safety policy: literal dot segments can change the target in
        // HTTP URL stacks. Check the completed path because separate substitutions
        // and authored text can compose a dot segment. Empty segments remain valid.
        // Server reference resolution and encoded-dot host admission are independent.
        if path.split('/').any(uri::dot_segment) {
            return Err(Diagnostic::new(Code::InvalidDestination)
                .contextual(DiagnosticContext::PreparedRequest));
        }
        if compiled.path.contains('{') {
            let concrete = self.store.concrete_paths.get_or_init(|| {
                let mut keys: HashMap<String, Vec<usize>> = HashMap::new();
                for (i, r) in self.store.records.iter().enumerate() {
                    let (p, _) = crate::paths_key::components(&r.path);
                    if !p.contains('{')
                        && let Ok(key) = crate::paths_key::literal(p, false, limits.target_bytes)
                    {
                        keys.entry(key).or_default().push(i);
                    }
                }
                keys
            });
            if let Some(indices) = concrete.get(&path) {
                for &index in indices {
                    let op = Operation {
                        store: self.store.clone(),
                        index,
                    };
                    if op.method() == self.method()
                        && op.has_server_at(&target, &input.selection, cancellation)?
                    {
                        return Err(Diagnostic::new(Code::InvalidDestination).reasoned(
                            DiagnosticReason::ConcretePath {
                                template: self.path().to_owned(),
                                concrete: op.path().to_owned(),
                            },
                        ));
                    }
                }
            }
        }
        target.truncate(target.len() - usize::from(target.ends_with('/')));
        let target_size = target.len().saturating_add(path.len());
        if target_size > limits.target_bytes {
            return Err(Diagnostic::limited(
                LimitKind::TargetBytes,
                limits.target_bytes,
                target_size,
            )
            .contextual(DiagnosticContext::PreparedRequest));
        }
        target.reserve_exact(path.len());
        append_path_piece(&mut target, &path, cancellation)?;
        drop(path);
        // A client MUST NOT send content in a TRACE request (RFC 9110 §9.3.8), so a
        // declaration that requires content cannot be met and supplied content refuses.
        if self.method() == Method::Trace {
            if let Some(body) = declarations.body.as_ref().filter(|body| body.required) {
                return Err(body.declaration.target.error(Code::InvalidDeclaration));
            }
            if !matches!(body, AdmittedBody::Absent) {
                return Err(
                    Diagnostic::new(Code::InvalidSelection).contextual(DiagnosticContext::Body)
                );
            }
        }
        let raw = matches!(body, AdmittedBody::Raw(_));
        let (mut body, body_kind, media) = prepare_body(
            self,
            declarations.body.as_ref(),
            input,
            body,
            self.store.edition.clone()?,
            &limits,
            cancellation,
        )
        .map_err(|e| e.election(SelectionKind::Media, None, None))?;
        if let Some((context, coding)) = coding
            && let Some(body) = body.as_mut().filter(|body| !raw && !body.is_empty())
        {
            encode_content(body, &coding, &limits, cancellation)
                .map_err(|e| e.contextual(context))?;
        }
        // A client MUST NOT send fields holding sensitive data the response might
        // disclose in a TRACE request, such as stored credentials or cookies (RFC 9110
        // §9.3.8). Only an anonymous alternative can be elected, and no field below
        // may hold a credential.
        let alternative = election.map_err(security)?;
        let trace = self.method() == Method::Trace;
        if trace
            && let Some(choice) = &alternative
            && choice.members().is_some_and(|entries| entries.len() != 0)
        {
            return Err(security(choice.error(Code::InvalidSelection)));
        }
        let mut applied = apply_security(
            &self.store.graph,
            &root,
            alternative.as_ref(),
            &target,
            input,
            SecurityFields {
                shared: &shared,
                published: &published,
                fixed_query_names: &compiled.fixed_names,
                headers: &mut headers,
                query: &mut query,
                cookies: &mut cookies,
            },
            &limits,
        )
        .map_err(security)?;
        applied.append(&mut keys);
        if !cookies.is_empty() {
            // A request has one Cookie field (RFC 6265 §5.4). A value supplied for the
            // whole field goes first in it, unread, and the pairs follow.
            let mut value = headers
                .iter()
                .position(|h| h.name().eq_ignore_ascii_case("cookie"))
                .map_or_else(Vec::new, |i| headers.remove(i).value().to_vec());
            if !value.is_empty() {
                value.extend(b"; ");
            }
            let size = pair_bytes(&cookies, 2, cancellation)?.saturating_add(value.len());
            if size > limits.document_bytes {
                return Err(Diagnostic::limited(
                    LimitKind::InputBytes,
                    limits.document_bytes,
                    size,
                )
                .contextual(DiagnosticContext::PreparedRequest));
            }
            let mut pairs = String::new();
            append_pairs(&mut pairs, &cookies, "; ", cancellation)?;
            value.extend(pairs.as_bytes());
            headers.push(Header::sensitive("Cookie", value));
        }
        if !headers
            .iter()
            .any(|h| h.name().eq_ignore_ascii_case("accept"))
            && let Some(accept) = declarations
                .accept
                .get_or_init(|| accept_header(self, &declarations.responses, None, &[]))
                .as_ref()
                .map_err(Clone::clone)?
        {
            headers.push(accept.clone());
        }
        if let Some(media) = media {
            if headers
                .iter()
                .any(|h| h.name().eq_ignore_ascii_case("content-type"))
            {
                return Err(Diagnostic::new(Code::InvalidHeader));
            }
            headers.push(Header::new("Content-Type", media.as_bytes()));
        } else if let Some(p) = content_type {
            return Err(p.node.error(Code::MissingInput));
        }
        // A key that the Paths key fixes is no caller's credential, but it is still a key.
        if trace
            && (!applied.is_empty()
                || !published.is_empty()
                || headers.iter().any(Header::carries_credentials))
        {
            return Err(
                Diagnostic::new(Code::InvalidHeader).contextual(DiagnosticContext::PreparedRequest)
            );
        }
        if let Some(content) = whole_content {
            // No pair, literal query or credential may be appended to the one content.
            if !query.is_empty() || !compiled.query.is_empty() || whole_present {
                return Err(Diagnostic::new(Code::InvalidSelection)
                    .contextual(DiagnosticContext::PreparedRequest));
            }
            let size = target.len().saturating_add(1).saturating_add(content.len());
            if size > limits.target_bytes {
                return Err(
                    Diagnostic::limited(LimitKind::TargetBytes, limits.target_bytes, size)
                        .contextual(DiagnosticContext::PreparedRequest),
                );
            }
            target.push('?');
            target.push_str(&content);
        } else if !query.is_empty() || whole_present {
            let size = pair_bytes(&query, 1, cancellation)?;
            let target_size = target.len().saturating_add(1).saturating_add(size);
            if target_size > limits.target_bytes {
                return Err(Diagnostic::limited(
                    LimitKind::TargetBytes,
                    limits.target_bytes,
                    target_size,
                )
                .contextual(DiagnosticContext::PreparedRequest));
            }
            target.reserve_exact(size.saturating_add(1));
            target.push('?');
            if bare.is_empty() {
                append_pairs(&mut target, &query, "&", cancellation)?;
            } else {
                for (i, (k, v)) in query.iter().enumerate() {
                    cancellation.check()?;
                    if i != 0 {
                        target.push('&');
                    }
                    target.push_str(k);
                    if bare.binary_search(&i).is_err() {
                        target.push('=');
                        target.push_str(v);
                    }
                }
            }
        }
        if target.len() > limits.target_bytes {
            return Err(Diagnostic::limited(
                LimitKind::TargetBytes,
                limits.target_bytes,
                target.len(),
            )
            .contextual(DiagnosticContext::PreparedRequest));
        }
        if headers.len() > limits.headers {
            return Err(
                Diagnostic::limited(LimitKind::HeaderCount, limits.headers, headers.len())
                    .contextual(DiagnosticContext::PreparedRequest),
            );
        }
        cancellation.check()?;
        uri::origin(&target)?;
        for h in &headers {
            h.validate()?;
        }
        // Each applied credential is in the request: its field or pair was written above.
        let mut credential_schemes: Vec<_> = applied.iter().map(|c| c.scheme.clone()).collect();
        sort_names(&mut credential_schemes);
        Ok(PreparedRequest {
            operation: self.clone(),
            compiled,
            method: self.method(),
            target,
            headers,
            body,
            body_kind,
            requires_content_length: required_length,
            limits,
            redirects: 0,
            applied: applied.into(),
            credential_schemes,
        })
    }
}

fn pair_bytes(
    pairs: &[(String, String)],
    separator: usize,
    cancellation: &crate::Cancellation,
) -> Result<usize, Diagnostic> {
    let mut size = 0usize;
    for (key, value) in pairs {
        cancellation.check()?;
        size = size
            .saturating_add(key.len())
            .saturating_add(value.len())
            .saturating_add(1)
            .saturating_add(separator);
    }
    Ok(size.saturating_sub(separator))
}
fn append_pairs(
    output: &mut String,
    pairs: &[(String, String)],
    separator: &str,
    cancellation: &crate::Cancellation,
) -> Result<(), Diagnostic> {
    for (index, (name, value)) in pairs.iter().enumerate() {
        cancellation.check()?;
        if index != 0 {
            output.push_str(separator);
        }
        output.push_str(name);
        output.push('=');
        output.push_str(value);
    }
    Ok(())
}

fn parameter_context(index: usize, value: &ParameterInput) -> DiagnosticContext {
    DiagnosticContext::Parameter {
        index,
        location: value.location,
        name: value.name.clone(),
    }
}
fn admit_input(input: &Input, limits: &Limits) -> Result<(), Diagnostic> {
    if input.headers.len() > limits.headers {
        return Err(Diagnostic::limited(
            LimitKind::HeaderCount,
            limits.headers,
            input.headers.len(),
        )
        .contextual(DiagnosticContext::CallerInput));
    }
    for actual in [
        input.parameters.len(),
        input.credentials.len(),
        input.selection.variables.len(),
    ] {
        if actual > limits.reference_steps {
            return Err(
                Diagnostic::limited(LimitKind::InputCount, limits.reference_steps, actual)
                    .contextual(DiagnosticContext::CallerInput),
            );
        }
    }
    let mut bytes = 0usize;
    let mut add = |n: usize| -> Result<(), Diagnostic> {
        bytes = bytes.checked_add(n).ok_or_else(|| {
            Diagnostic::limited(LimitKind::InputBytes, limits.document_bytes, usize::MAX)
                .contextual(DiagnosticContext::CallerInput)
        })?;
        if bytes > limits.document_bytes {
            Err(
                Diagnostic::limited(LimitKind::InputBytes, limits.document_bytes, bytes)
                    .contextual(DiagnosticContext::CallerInput),
            )
        } else {
            Ok(())
        }
    };
    for p in &input.parameters {
        add(p.name.len())?;
        add(match &p.value {
            ParameterValue::Logical(value) => value.raw().len(),
            ParameterValue::Serialized(content) | ParameterValue::Encoded(content) => content.len(),
        })?;
    }
    for h in &input.headers {
        add(h.name().len())?;
        add(h.value().len())?;
    }
    for (k, v) in &input.selection.variables {
        add(k.len())?;
        add(v.len())?;
    }
    for s in [&input.selection.media, &input.selection.base_url]
        .into_iter()
        .flatten()
    {
        add(s.len())?;
    }
    for (k, c) in &input.credentials {
        add(k.len())?;
        match &c.value {
            CredentialValue::Basic { username, password } => {
                add(username.len())?;
                add(password.len())?;
            }
            CredentialValue::Bearer(s) | CredentialValue::ApiKey(s) => add(s.len())?,
        }
        for s in &c.origins {
            add(s.len())?;
        }
    }
    Ok(())
}

fn choose_server(
    list: Option<&Value>,
    base: Option<&str>,
    selection: &Selection,
    root: &Value,
    limits: &Limits,
) -> Result<String, Diagnostic> {
    let servers = match list {
        None => vec![],
        Some(v) => v
            .elements()
            .ok_or_else(|| v.error(Code::InvalidDeclaration))?
            .collect::<Vec<_>>(),
    };
    if servers.is_empty() {
        if selection.server.is_some_and(|i| i != 0) || !selection.variables.is_empty() {
            return Err(root.error(Code::InvalidSelection));
        }
        return uri::server_target("/", base);
    }
    let expand = |server: &Value| -> Result<String, Diagnostic> {
        let template = required_string(server, "url")?;
        let mut s = template.clone();
        let mut touched = BTreeMap::new();
        let vars = server.get("variables");
        while let Some(begin) = s.find('{') {
            let end = s[begin + 1..]
                .find('}')
                .map(|i| i + begin + 1)
                .ok_or_else(|| server.error(Code::InvalidDeclaration))?;
            let name = s[begin + 1..end].to_owned();
            let v = vars
                .as_ref()
                .and_then(|v| v.get(&name))
                .ok_or_else(|| server.error(Code::InvalidDeclaration))?;
            let default = required_string(&v, "default")?;
            let value = selection.variables.get(&name).unwrap_or(&default);
            if value.contains(['{', '}']) {
                return Err(v
                    .error(Code::InvalidDestination)
                    .with_setting(format!("server.variables.{name}"))
                    .election(SelectionKind::ServerVariable, None, Some(name.clone())));
            }
            if let Some(en) = v.get("enum") {
                let values = en
                    .elements()
                    .ok_or_else(|| en.error(Code::InvalidDeclaration))?
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| v.error(Code::InvalidDeclaration))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if values.is_empty() || !values.contains(&default) {
                    return Err(v.error(Code::InvalidDeclaration));
                }
                if !values.contains(value) {
                    return Err(v
                        .error(Code::InvalidSelection)
                        .with_setting(format!("server.variables.{name}"))
                        .election(SelectionKind::ServerVariable, None, Some(name.clone())));
                }
            }
            if s.len()
                .saturating_sub(end + 1 - begin)
                .checked_add(value.len())
                .is_none_or(|n| n > limits.target_bytes)
            {
                return Err(Diagnostic::limited(
                    LimitKind::TargetBytes,
                    limits.target_bytes,
                    s.len()
                        .saturating_sub(end + 1 - begin)
                        .saturating_add(value.len()),
                )
                .contextual(DiagnosticContext::Selection {
                    kind: SelectionKind::ServerVariable,
                    index: None,
                    key: Some(name.clone()),
                }));
            }
            s.replace_range(begin..=end, value);
            touched.insert(name, value.len());
        }
        if let Some(name) = selection
            .variables
            .keys()
            .find(|n| !touched.contains_key(*n))
        {
            return Err(server.error(Code::InvalidSelection).election(
                SelectionKind::ServerVariable,
                None,
                Some(name.clone()),
            ));
        }
        if s.contains('}') {
            return Err(server.error(Code::InvalidSelection));
        }
        if let Some((name, _)) =
            uri::server_expansion_defect(&template, &s, |name| touched.get(name).copied())
        {
            return Err(server.error(Code::InvalidDestination).election(
                SelectionKind::ServerVariable,
                None,
                Some(name.to_owned()),
            ));
        }
        uri::server_target(&s, base).map_err(|error| {
            let error = server.locate(error);
            let Some(name) = touched.keys().next().filter(|_| touched.len() == 1) else {
                return error;
            };
            let sendable = |value: &str| {
                uri::server_target(&template.replace(&format!("{{{name}}}"), value), base).is_ok()
            };
            let choices = vars.as_ref().and_then(|vars| vars.get(name)?.get("enum"));
            let can_replace = if let Some(values) = choices.as_ref().and_then(Value::elements) {
                values
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .any(|v| sendable(&v))
            } else {
                [
                    "443",
                    "api.example",
                    "https",
                    "x",
                    "https://api.example",
                    "::1",
                ]
                .into_iter()
                .any(sendable)
            };
            if can_replace {
                error.with_setting(format!("server.variables.{name}"))
            } else {
                error
            }
        })
    };
    if let Some(i) = selection.server {
        return expand(
            servers
                .get(i)
                .ok_or_else(|| root.error(Code::InvalidSelection))?,
        );
    }
    let mut usable = vec![];
    let mut errors = vec![];
    for s in &servers {
        match expand(s) {
            Ok(s) => {
                usable.push(s);
                if usable.len() > 1 {
                    return Err(list.unwrap_or(root).error(Code::AmbiguousSelection));
                }
            }
            Err(e) => errors.push(e),
        }
    }
    match usable.len() {
        1 => Ok(usable.remove(0)),
        0 => Err(errors
            .into_iter()
            .next()
            .unwrap_or_else(|| root.error(Code::InvalidSelection))),
        _ => Err(list.unwrap_or(root).error(Code::AmbiguousSelection)),
    }
}

// A marker is matched only in the existing path. Replacement bytes are never
// reinterpreted during this substitution. The caller admits the complete size
// before allocation; byte offsets from match_indices are valid UTF-8 boundaries.
fn replace_path_marker(
    path: &str,
    marker: &str,
    replacement: &str,
    size: usize,
    cancellation: &crate::Cancellation,
) -> Result<String, Diagnostic> {
    cancellation.check()?;
    let mut result = String::with_capacity(size);
    let mut cursor = 0;
    for (offset, _) in path.match_indices(marker) {
        append_path_piece(&mut result, &path[cursor..offset], cancellation)?;
        append_path_piece(&mut result, replacement, cancellation)?;
        cursor = offset + marker.len();
    }
    append_path_piece(&mut result, &path[cursor..], cancellation)?;
    debug_assert_eq!(result.len(), size);
    Ok(result)
}
fn append_path_piece(
    out: &mut String,
    text: &str,
    cancellation: &crate::Cancellation,
) -> Result<(), Diagnostic> {
    let mut cursor = 0;
    while cursor < text.len() {
        cancellation.check()?;
        let mut end = cursor.saturating_add(4096).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        out.push_str(&text[cursor..end]);
        cursor = end;
    }
    cancellation.check()
}
pub(crate) struct Serialized {
    pub(crate) value: String,
    pub(crate) pairs: Vec<(String, String)>,
}
fn scalar(v: &Value) -> Result<String, Diagnostic> {
    match v.kind() {
        ValueKind::String => Ok(v.as_str().unwrap().to_owned()),
        ValueKind::Number | ValueKind::Boolean => Ok(v.raw().to_owned()),
        _ => Err(v.error(Code::UnsupportedValue)),
    }
}
fn walk_parameter(
    value: &Value,
    parameter: &Parameter,
    format: Option<crate::ArrayFormat>,
    max: usize,
    emit: &mut crate::style::Emit<'_>,
) -> Result<(), Diagnostic> {
    if let Some(codec) = parameter.content {
        if format.is_some() {
            return Err(parameter.node.error(Code::InvalidSelection));
        }
        return crate::style::walk_content(value, &parameter.name, codec, emit);
    }
    // Swagger multi carries one pair per scalar. Use the same bounded
    // two-pass encoder as other query pairs, without RFC 6570 omissions
    // or reformatting exact numeral spellings.
    if parameter.collection.as_deref() == Some("multi") {
        use crate::style::{Atom, Event, Name};
        let items = value
            .elements()
            .ok_or_else(|| value.error(Code::UnsupportedValue))?;
        for item in items {
            emit(Event::Begin(Name::Plain(&parameter.name)))?;
            write_legacy_item(&item, &parameter.node, &mut Vec::new(), &mut |part| {
                emit(Event::Atom(match part {
                    LegacyPart::Item(item) => match item.kind() {
                        ValueKind::String => Atom::Scalar(item),
                        ValueKind::Number | ValueKind::Boolean => Atom::Json(item),
                        _ => return Err(item.error(Code::UnsupportedValue)),
                    },
                    LegacyPart::Separator(separator) => Atom::Delimiter(separator.as_bytes()),
                }))
            })?;
            emit(Event::End)?;
        }
        return Ok(());
    }
    let config = parameter.config();
    if parameter.location == ParameterLocation::Query {
        crate::array_format::walk(
            value,
            &parameter.name,
            config,
            &parameter.node,
            format,
            max,
            emit,
        )
    } else {
        crate::style::walk(value, &parameter.name, config, &parameter.node, emit)
    }
}

/// How a parameter's or header's `content` writes a value under its media type, if this
/// client can. `text` admits a range that is read as text/plain.
fn content_codec(
    media: &MediaType,
    text: bool,
    edition: Edition,
    location: ParameterLocation,
) -> Option<crate::style::ContentCodec> {
    if media
        .parameter("charset")
        .is_some_and(|charset| charset != "utf-8")
    {
        None
    } else if media.is_json() {
        Some(crate::style::ContentCodec::Json)
    } else if text || media.essence == "text/plain"
        // The adapter supplies a serialized RFC 9264 field value.
        || (edition == Edition::OpenApi32 && location == ParameterLocation::Header && media.essence == "application/linkset")
    {
        Some(crate::style::ContentCodec::Text)
    } else {
        None
    }
}

/// The value of a header that an unnamed multipart part declares, written as a header
/// parameter with the same `schema` or `content` is (OpenAPI 3.2 §4.21). `None` for an
/// undefined value, which leaves the header out.
pub(crate) fn part_header(
    graph: &crate::graph::Graph,
    name: &str,
    header: &Value,
    value: &Value,
    limits: &Limits,
    cancel: &crate::Cancellation,
) -> Result<Option<String>, Diagnostic> {
    let mut work = DescriptorWork::with_cancellation(limits, cancel);
    let resolved = work.resolve(graph, header, ReferenceKind::Header)?;
    let node = resolved.target.clone();
    let invalid = |node: &Value| node.error(Code::InvalidDeclaration);
    let content = match (node.get("schema"), node.get("content")) {
        (Some(_), Some(_)) => return Err(invalid(&node)),
        (None, None) => {
            return Err(node
                .error(Code::UnsupportedParameter)
                .reasoned(DiagnosticReason::MissingParameterValueDescription));
        }
        (Some(_), None) => {
            if (work.optional(&node, "style")?).is_some_and(|style| style != "simple") {
                return Err(invalid(&node));
            }
            None
        }
        (None, Some(content)) => {
            let mut entries = content.members().ok_or_else(|| invalid(&content))?;
            let (Some((media, authored)), None) = (entries.next(), entries.next()) else {
                return Err(invalid(&content));
            };
            let media = parse_media(media, true).map_err(|_| invalid(&authored))?;
            if authored.get("$ref").is_some() {
                work.resolve(graph, &authored, ReferenceKind::MediaType)?;
            }
            // As for a parameter, these two ranges are read as text/plain.
            let text = matches!(media.essence.as_str(), "*/*" | "text/*")
                && media.parameters().next().is_none();
            let location = ParameterLocation::Header;
            let codec = content_codec(&media, text, Edition::OpenApi32, location);
            Some(codec.ok_or_else(|| {
                node.error(Code::UnsupportedParameter)
                    .reasoned(DiagnosticReason::UnsupportedStyleCombination)
            })?)
        }
    };
    let parameter = Parameter {
        api_keys: Vec::new(),
        form_keys: Default::default(),
        array_formats: crate::array_format::NONE,
        explode: content.is_none() && bool_field(&node, "explode", false)?,
        resolved,
        node,
        name: name.to_owned(),
        location: ParameterLocation::Header,
        required: false,
        style: crate::style::Style::Simple,
        reserved: false,
        only_objects: false,
        unsupported: None,
        has_content: content.is_some(),
        content,
        fixed: false,
        fixed_empty: false,
        query_form: None,
        collection: None,
        schema_context: None,
    };
    if content.is_none() && crate::array_format::undefined(value, parameter.config()) {
        return Ok(None);
    }
    let text = serialize_style(value, None, &parameter, limits, cancel, &mut 0)?.value;
    // RFC 5322 §2.2 writes a field in US-ASCII, and its reader drops space at either end.
    let blank = |b: &u8| matches!(b, b' ' | b'\t');
    let bytes = text.as_bytes();
    if bytes.first().is_some_and(blank)
        || bytes.last().is_some_and(blank)
        || !bytes.iter().all(|b| b.is_ascii_graphic() || blank(b))
    {
        return Err(value.error(Code::InvalidHeader));
    }
    Ok(Some(text))
}

/// Whether content can be a header field's value or a cookie's as it is.
fn field_content(
    bytes: &[u8],
    cookie: bool,
    cancel: &crate::Cancellation,
) -> Result<bool, Diagnostic> {
    // A cookie is sent as it is, so its content must already be a cookie-value.
    let octets = if cookie { cookie_octets(bytes) } else { bytes };
    for chunk in octets.chunks(4096) {
        cancel.check()?;
        if !chunk.iter().all(|&b| {
            if cookie {
                cookie_octet(b)
            } else {
                b == b'\t' || b >= 32 && b != 127
            }
        }) {
            return Ok(false);
        }
    }
    let blank = |b: Option<&u8>| b.is_some_and(|b| b" \t".contains(b));
    Ok(cookie || !blank(bytes.first()) && !blank(bytes.last()))
}

/// Write content that the caller has serialized, as `serialize_style` writes a content value.
fn serialize_content(
    content: &[u8],
    parameter: &Parameter,
    limits: &Limits,
    cancel: &crate::Cancellation,
    aggregate: &mut usize,
) -> Result<Serialized, Diagnostic> {
    use crate::style::{Escape, Protection};
    let invalid = || parameter.node.error(Code::InvalidHeader);
    let mut write = |bytes: &[u8], mode| {
        let mut text = Vec::new();
        crate::style::encode(bytes, mode, &mut |chunk| {
            cancel.check()?;
            charge_parameter(aggregate, chunk.len(), parameter.location, limits)?;
            text.extend_from_slice(chunk);
            Ok(())
        })?;
        String::from_utf8(text).map_err(|_| invalid())
    };
    let pair = |name, value| Serialized {
        value: String::new(),
        pairs: vec![(name, value)],
    };
    Ok(match parameter.location {
        ParameterLocation::Query => pair(
            write(parameter.name.as_bytes(), Escape::FormContent)?,
            write(content, Escape::FormContent)?,
        ),
        ParameterLocation::Header | ParameterLocation::Cookie => {
            let cookie = parameter.location == ParameterLocation::Cookie;
            if cookie && !cookie_name(&parameter.name) || !field_content(content, cookie, cancel)? {
                return Err(invalid());
            }
            let value = write(content, Escape::Literal)?;
            if cookie {
                pair(parameter.name.clone(), value)
            } else {
                Serialized {
                    value,
                    pairs: Vec::new(),
                }
            }
        }
        ParameterLocation::Path | ParameterLocation::QueryString => Serialized {
            value: write(
                content,
                Escape::Style {
                    reserved: false,
                    path: parameter.location == ParameterLocation::Path,
                    cookie: false,
                    protected: Protection::None,
                },
            )?,
            pairs: Vec::new(),
        },
    })
}

/// A whole query that is already percent-encoded: RFC 3986 §3.4's `query`, as it is except that
/// an apostrophe is `%27`, as the URL Standard writes it in the query of an http URL.
fn encoded_query(
    query: &[u8],
    parameter: &Parameter,
    limits: &Limits,
    cancel: &crate::Cancellation,
    aggregate: &mut usize,
) -> Result<Serialized, Diagnostic> {
    let mut value = String::new();
    let mut hex = 0;
    for chunk in query.chunks(4096) {
        cancel.check()?;
        let apostrophes = chunk.iter().filter(|&&b| b == b'\'').count();
        charge_parameter(
            aggregate,
            chunk.len() + 2 * apostrophes,
            parameter.location,
            limits,
        )?;
        for &b in chunk {
            let valid = if hex > 0 {
                hex -= 1;
                b.is_ascii_hexdigit()
            } else {
                hex = if b == b'%' { 2 } else { 0 };
                b.is_ascii_alphanumeric() || b"%-._~!$&'()*+,;=:@/?".contains(&b)
            };
            if !valid {
                return Err(parameter.node.error(Code::UnsupportedValue));
            }
            if b == b'\'' {
                value.push_str("%27");
            } else {
                value.push(b.into());
            }
        }
    }
    if hex > 0 {
        return Err(parameter.node.error(Code::UnsupportedValue));
    }
    Ok(Serialized {
        value,
        pairs: Vec::new(),
    })
}

fn charge_parameter(
    aggregate: &mut usize,
    bytes: usize,
    location: ParameterLocation,
    limits: &Limits,
) -> Result<(), Diagnostic> {
    let (kind, maximum) = match location {
        ParameterLocation::Header | ParameterLocation::Cookie => {
            (LimitKind::InputBytes, limits.document_bytes)
        }
        _ => (LimitKind::TargetBytes, limits.target_bytes),
    };
    *aggregate = aggregate.saturating_add(bytes);
    if *aggregate > maximum {
        return Err(Diagnostic::limited(kind, maximum, *aggregate));
    }
    Ok(())
}

fn serialize_style(
    value: &Value,
    format: Option<crate::ArrayFormat>,
    parameter: &Parameter,
    limits: &Limits,
    cancel: &crate::Cancellation,
    aggregate: &mut usize,
) -> Result<Serialized, Diagnostic> {
    use crate::style::{Atom, Escape, Event, Name};
    let location = parameter.location;
    let pairs = matches!(
        location,
        ParameterLocation::Query | ParameterLocation::Cookie
    );
    let header = matches!(
        location,
        ParameterLocation::Header | ParameterLocation::Cookie
    );
    let (maximum, kind) = if header {
        (limits.document_bytes, LimitKind::InputBytes)
    } else {
        (limits.target_bytes, LimitKind::TargetBytes)
    };
    let cfg = parameter.config();
    let cookie = location == ParameterLocation::Cookie;
    // A cookie content parameter's representation is checked whole below.
    let form_cookie = cookie && parameter.content.is_none();
    let mode = if location == ParameterLocation::Header
        || cookie
            && (parameter.content.is_some()
                || parameter
                    .node
                    .get("style")
                    .is_some_and(|v| v.as_str() == Some("cookie")))
    {
        Escape::Literal
    } else if parameter.content.is_some() && location == ParameterLocation::Query {
        Escape::FormContent
    } else {
        Escape::Style {
            reserved: cfg.reserved,
            path: location == ParameterLocation::Path,
            cookie,
            protected: if format == Some(crate::ArrayFormat::Comma)
                && crate::array_format::needs_format(value, cfg)
            {
                crate::style::Protection::Comma
            } else {
                cfg.protected(value)
            },
        }
    };
    // A cookie name is matched as it is, so it is never encoded (RFC 6265 §4.1.1).
    let name_mode = if cookie { Escape::Literal } else { mode.name() };
    // An exploded form object writes only its members' names, each checked below.
    let members = parameter.content.is_none()
        && cfg.style == crate::style::Style::Form
        && cfg.explode
        && value.kind() == ValueKind::Object;
    if cookie && !members && !cookie_name(&parameter.name) {
        return Err(parameter.node.error(Code::InvalidHeader));
    }
    if let Some(codec) = parameter.content
        && matches!(
            location,
            ParameterLocation::Header | ParameterLocation::Cookie
        )
    {
        let bytes = match codec {
            crate::style::ContentCodec::Json => value.raw().as_bytes(),
            crate::style::ContentCodec::Text => crate::style::bytes(value)?,
        };
        if !field_content(bytes, cookie, cancel)? {
            return Err(value.error(Code::InvalidHeader));
        }
    }
    // Count each output name/value before any encoded strings are allocated.
    // The count vector has one entry per emitted pair, bounded independently by nodes.
    let mut lengths: Vec<(usize, usize)> = Vec::new();
    let mut output = Vec::new();
    let mut total = *aggregate;
    for writing in [false, true] {
        let mut index = 0;
        let mut name_bytes = Vec::new();
        let mut value_bytes = Vec::new();
        if writing {
            output.reserve_exact(lengths.len());
        }
        walk_parameter(value, parameter, format, maximum, &mut |event| {
            cancel.check()?;
            let mut charge = |n: usize| {
                total = total
                    .checked_add(n)
                    .ok_or_else(|| Diagnostic::limited(kind, maximum, usize::MAX))?;
                if total > maximum {
                    return Err(Diagnostic::limited(kind, maximum, total));
                }
                Ok(())
            };
            match event {
                Event::Begin(name) => {
                    if writing {
                        let (n, v) = lengths[index];
                        name_bytes = Vec::with_capacity(n);
                        value_bytes = Vec::with_capacity(v);
                    } else {
                        if index >= limits.nodes {
                            return Err(Diagnostic::limited(
                                LimitKind::Nodes,
                                limits.nodes,
                                index + 1,
                            ));
                        }
                        crate::form::reserve_admitted(&mut lengths, limits.nodes);
                        lengths.push((0, 0));
                        if pairs {
                            if cookie && !matches!(name, Name::Plain(text) if cookie_name(text)) {
                                return Err(value.error(Code::InvalidHeader));
                            }
                            if index > 0 {
                                charge(if cookie { 2 } else { 1 })?;
                            }
                            charge(1)?; // '='
                        }
                    }
                    if pairs {
                        for text in name.pieces() {
                            crate::style::encode(text.as_bytes(), name_mode, &mut |chunk| {
                                cancel.check()?;
                                if writing {
                                    name_bytes.extend_from_slice(chunk);
                                } else {
                                    charge(chunk.len())?;
                                    lengths[index].0 += chunk.len();
                                }
                                Ok(())
                            })?;
                        }
                    }
                }
                Event::Atom(atom) => {
                    let decimal;
                    let (bytes, escaping) = match atom {
                        Atom::Scalar(v) => {
                            decimal = crate::style::decimal(v, maximum)?;
                            (
                                decimal
                                    .as_deref()
                                    .map(str::as_bytes)
                                    .unwrap_or(crate::style::bytes(v)?),
                                mode,
                            )
                        }
                        Atom::Json(v) => (v.raw().as_bytes(), mode),
                        Atom::Key(k) => (k.as_bytes(), mode.name()),
                        Atom::Separator(s) => (s, Escape::Literal),
                        Atom::Delimiter(s) => (s, mode.delimiter(s)),
                    };
                    if !writing
                        && parameter.content.is_none()
                        && location == ParameterLocation::Header
                        && matches!(value.kind(), ValueKind::Array | ValueKind::Object)
                        && matches!(atom, Atom::Key(_) | Atom::Scalar(_))
                        && bytes.iter().any(|b| matches!(b, b',' | b'='))
                    {
                        return Err(value
                            .error(Code::UnsupportedValue)
                            .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                    }
                    crate::style::encode(bytes, escaping, &mut |chunk| {
                        cancel.check()?;
                        if writing {
                            value_bytes.extend_from_slice(chunk);
                        } else {
                            if form_cookie && !chunk.iter().copied().all(cookie_octet) {
                                return Err(value.error(Code::InvalidHeader));
                            }
                            charge(chunk.len())?;
                            lengths[index].1 += chunk.len();
                        }
                        Ok(())
                    })?;
                }
                Event::End => {
                    if writing {
                        let take_text = |bytes: &mut Vec<u8>| {
                            String::from_utf8(std::mem::take(bytes)).expect("encoded text")
                        };
                        output.push((take_text(&mut name_bytes), take_text(&mut value_bytes)));
                    }
                    index += 1;
                }
                Event::Check => {}
            }
            Ok(())
        })?;
    }
    *aggregate = total;
    if pairs {
        Ok(Serialized {
            value: String::new(),
            pairs: output,
        })
    } else {
        Ok(Serialized {
            value: output.pop().map(|(_, v)| v).unwrap_or_default(),
            pairs: Vec::new(),
        })
    }
}

// In 3.2 the key, including any parameters, belongs to the Response
// Object. A referenced Media Type Object supplies details, not a key.
// Charge every key on each use before parsing, even one we would ignore.
// No key copies, schema inspection or media lookups are needed here.
fn admit_response_keys(node: &Value, work: &mut DescriptorWork<'_>) -> Result<(), Diagnostic> {
    if let Some(content) = node.get("content") {
        for (key, value) in content
            .members()
            .ok_or_else(|| content.error(Code::InvalidDeclaration))?
        {
            work.entry(&value)?;
            work.admit_text(&value, key)?;
            if parse_media(key, true).is_err() {
                continue;
            }
            if value.kind() != ValueKind::Object {
                return Err(value.error(Code::InvalidDeclaration));
            }
            if let Some(reference) = value.get("$ref")
                && reference.as_str().is_none()
            {
                return Err(reference.error(Code::InvalidReference));
            }
        }
    }
    Ok(())
}

pub(crate) fn ignored_media(
    node: &Value,
    work: &mut DescriptorWork<'_>,
) -> Result<Vec<(String, Code)>, Diagnostic> {
    let mut ignored = Vec::new();
    if let Some(content) = node.get("content")
        && let Some(entries) = content.members()
    {
        for (key, v) in entries {
            if let Err(e) = parse_media(key, true) {
                work.entry(&v)?;
                ignored.push((work.text(&v, key)?, e.code()));
            }
        }
    }
    Ok(ignored)
}
fn excluded_sequence(essence: &str) -> bool {
    matches!(
        essence,
        "application/jsonl"
            | "application/x-ndjson"
            | "application/json-seq"
            | "text/event-stream"
            | "multipart/mixed"
    ) || essence.ends_with("+json-seq")
}
// Use the same status precedence during selection and when a response arrives.
fn response_for_status(responses: &[(String, Value)], status: u16) -> Option<&(String, Value)> {
    let exact = status.to_string();
    let range = format!("{}XX", status / 100);
    [exact.as_str(), range.as_str(), "default"]
        .into_iter()
        .find_map(|key| responses.iter().find(|(s, _)| s == key))
}

// This path only adds an explicit SSE choice where ordinary matching
// found none. Don't resolve an unrelated media entry or a shadowed
// status. A single header applies to all matching success responses.
fn event_stream_available(
    operation: &Operation,
    responses: &[(String, Value)],
    selected: &MediaType,
) -> Result<bool, Diagnostic> {
    if operation.method() == Method::Head {
        return Ok(false);
    }
    let mut work = DescriptorWork::new(&operation.store.limits);
    let mut found = false;
    for (status, response) in responses {
        let eligible = match status.as_str() {
            "204" | "205" => false,
            "2XX" | "default" => (200..300).any(|code| {
                !matches!(code, 204 | 205)
                    && response_for_status(responses, code).is_some_and(|(s, _)| s == status)
            }),
            _ => status.starts_with('2'),
        };
        if !eligible {
            continue;
        }
        let Some(content) = response.get("content") else {
            continue;
        };
        let mut best = None;
        let mut tied = false;
        for (name, value) in content.members().into_iter().flatten() {
            work.admit_text(&value, name)?;
            let Ok(key) = parse_media(name, false) else {
                continue;
            };
            if let Some(rank) = media_matches(&key, selected) {
                if best.as_ref().is_none_or(|(old, _)| rank > *old) {
                    best = Some((rank, value));
                    tied = false;
                } else if best.as_ref().is_some_and(|(old, _)| rank == *old) {
                    tied = true;
                }
            }
        }
        if tied {
            return Err(content.error(Code::AmbiguousSelection));
        }
        let Some((_, entry)) = best else { continue };
        let media = operation.resolve_media(&entry, &mut work)?;
        // Whole-stream and per-item schemas are independently optional.
        // Header negotiation checks their shapes, not their contents.
        for field in ["schema", "itemSchema"] {
            if let Some(schema) = media.get(field)
                && !matches!(schema.kind(), ValueKind::Object | ValueKind::Boolean)
            {
                return Err(schema.error(Code::InvalidDeclaration));
            }
        }
        found = true;
    }
    Ok(found)
}
fn accept_header(
    operation: &Operation,
    responses: &[(String, Value)],
    selected: Option<&str>,
    failures: &[u16],
) -> Result<Option<Header>, Diagnostic> {
    use std::collections::BTreeSet;
    let limits = &operation.store.limits;
    let openapi32 = operation.store.edition == Ok(Edition::OpenApi32);
    let selected = selected.map(|s| parse_media(s, false)).transpose()?;
    let mut ranges = BTreeSet::new();
    let mut matched = false;
    let mut success_keys = false;
    let mut success_range = false;
    let mut bytes = 0usize;
    let status_key = |status| response_for_status(responses, status).map(|(s, _)| s.as_str());
    for (status, response) in responses {
        let Some(content) = response.get("content") else {
            continue;
        };
        let success = status.starts_with('2');
        let covers_success = success
            || selected.is_some()
                && status == "default"
                && (200..300).any(|n| status_key(n) == Some("default"));
        let include = selected.is_none()
            || failures
                .iter()
                .any(|n| status_key(*n) == Some(status.as_str()));
        // A content that is no object matches nothing, as a malformed key does.
        for (name, _) in content.members().into_iter().flatten() {
            success_keys |= success;
            let Ok(range) = parse_media(name, true) else {
                continue;
            };
            if openapi32
                && matches!(
                    range.essence.as_str(),
                    "text/event-stream" | "multipart/mixed"
                )
            {
                continue;
            }
            if range.parameter("q").is_some() {
                continue;
            }
            success_range |= success;
            if covers_success && let Some(media) = &selected {
                matched |= accepts_choice(&range, media);
            }
            if include && ranges.insert(range.to_string()) {
                bytes = bytes.saturating_add(name.len() + 2);
                if bytes > limits.document_bytes {
                    return Err(content.locate(Diagnostic::limited(
                        LimitKind::InputBytes,
                        limits.document_bytes,
                        bytes,
                    )));
                }
            }
        }
    }
    if let Some(media) = selected {
        if !matched
            && openapi32
            && media.essence() == "text/event-stream"
            && media.parameter("q").is_none()
        {
            matched = event_stream_available(operation, responses, &media)?;
        }
        if !matched || media.parameter("q").is_some() {
            return Err(Diagnostic::new(Code::InvalidMedia));
        }
        ranges.insert(media.to_string());
    } else if success_keys && !success_range {
        return Ok(None);
    }
    Ok(accept_field(ranges))
}
// A selector narrows only the parameters that it names. Shared with the
// OpenAPI content-key path, including support for wildcard ranges.
fn accepts_choice(range: &MediaType, media: &MediaType) -> bool {
    specificity(range, media).is_some()
        && range
            .parameters()
            .all(|(name, value)| media.parameter(name).is_none_or(|s| s == value))
}

// Swagger has one list for the entire operation. Only a response with a
// schema can carry a body. Resolve status precedence before looking at it.
fn swagger_accept(
    operation: &Operation,
    responses: &[(String, Value)],
    selected: Option<&str>,
    failures: &[u16],
) -> Result<Option<Header>, Diagnostic> {
    let unavailable = || match selected {
        None => Ok(None),
        Some(_) => Err(Diagnostic::new(Code::InvalidMedia)),
    };
    let Some(list) = operation.swagger_media("produces") else {
        return unavailable();
    };
    if operation.method() == Method::Head {
        return unavailable();
    }
    let limits = &operation.store.limits;
    let has_body = |status| {
        !matches!(status, 204 | 205 | 304)
            && response_for_status(responses, status).is_some_and(|(_, response)| {
                response
                    .get("schema")
                    .is_some_and(|schema| schema.kind() == ValueKind::Object)
            })
    };
    let success = (200..300).any(has_body);
    if !success && (selected.is_some() || !(300..600).any(has_body)) {
        return unavailable();
    }
    let check_bytes = |n: usize| {
        if n > limits.document_bytes {
            Err(Diagnostic::limited(
                LimitKind::InputBytes,
                limits.document_bytes,
                n,
            ))
        } else {
            Ok(())
        }
    };
    let mut ranges = std::collections::BTreeSet::new();
    let mut include = true;
    let mut matched = false;
    let choice = if let Some(text) = selected {
        check_bytes(text.len().saturating_add(std::mem::size_of_val(failures)))?;
        let choice = parse_media(text, false)?;
        if choice.parameter("q").is_some() {
            return unavailable();
        }
        // Bounded by the status space even for repeated caller codes.
        let mut seen = [false; 600];
        include = failures.iter().copied().any(|n| {
            (300..600).contains(&n)
                && !std::mem::replace(&mut seen[n as usize], true)
                && has_body(n)
        });
        Some(choice)
    } else {
        None
    };
    let mut work = DescriptorWork::new(limits);
    for item in list
        .elements()
        .ok_or_else(|| list.error(Code::InvalidDeclaration))?
    {
        let name = item
            .as_str()
            .ok_or_else(|| item.error(Code::InvalidDeclaration))?;
        work.admit_text(&item, name)?;
        // Text that is no media type governs nothing, as in the description.
        let Ok(range) = parse_media(name, true) else {
            continue;
        };
        if range.parameter("q").is_some() {
            return Err(item.error(Code::InvalidMedia));
        }
        if let Some(media) = &choice {
            matched |= accepts_choice(&range, media);
        }
        if include {
            ranges.insert(range.to_string());
        }
    }
    if let Some(media) = choice {
        if !matched {
            return unavailable();
        }
        ranges.insert(media.to_string());
    }
    // Canonical parameter spelling can occupy more bytes than the input.
    let size = ranges
        .iter()
        .fold(ranges.len().saturating_sub(1).saturating_mul(2), |n, s| {
            n.saturating_add(s.len())
        });
    check_bytes(size)?;
    Ok(accept_field(ranges))
}
fn accept_field(ranges: std::collections::BTreeSet<String>) -> Option<Header> {
    (!ranges.is_empty())
        .then(|| Header::new("Accept", ranges.into_iter().collect::<Vec<_>>().join(", ")))
}
pub(crate) fn token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}
/// RFC 6265 §4.1.1 cookie-name: a token.
fn cookie_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(token)
}
/// RFC 6265 §4.1.1 cookie-octet: visible US-ASCII but DQUOTE, comma, semicolon and backslash.
fn cookie_octet(b: u8) -> bool {
    matches!(b, 0x21 | 0x23..=0x2B | 0x2D..=0x3A | 0x3C..=0x5B | 0x5D..=0x7E)
}
/// The octets of an RFC 6265 §4.1.1 cookie-value, which may be in double quotes.
fn cookie_octets(value: &[u8]) -> &[u8] {
    match value {
        [b'"', octets @ .., b'"'] => octets,
        _ => value,
    }
}
fn cookie_value(value: &[u8]) -> bool {
    cookie_octets(value).iter().copied().all(cookie_octet)
}
type BodyEncoding = (Option<Arc<[u8]>>, &'static str, Option<String>);
fn prepare_body(
    operation: &Operation,
    decl: Option<&BodyDeclaration>,
    input: &Input,
    body: AdmittedBody<'_>,
    edition: Edition,
    limits: &Limits,
    cancellation: &crate::Cancellation,
) -> Result<BodyEncoding, Diagnostic> {
    let absent = matches!(body, AdmittedBody::Absent);
    let Some(decl) = decl else {
        if absent && input.selection.media.is_none() {
            return Ok((None, "absent", None));
        }
        return Err(Diagnostic::new(Code::InvalidSelection));
    };
    let source = &decl.declaration.target;
    if absent {
        if decl.required {
            return Err(source.error(Code::MissingBody));
        }
        return Ok((None, "absent", None));
    }
    let completed = if decl.media.is_empty()
        && let Some(selected) = &input.selection.media
    {
        operation.complete_media(
            decl,
            selected,
            &mut DescriptorWork::with_cancellation(limits, cancellation),
        )?
    } else {
        None
    };
    let mut entries = Vec::new();
    for m in decl.media.iter().chain(&completed) {
        if let Ok(key) = parse_media(&m.media_type, true) {
            entries.push((m, key));
        }
    }
    if edition == Edition::OpenApi32 && entries.len() > 1 {
        let mut keys = HashSet::new();
        if entries.iter().any(|(_, key)| !keys.insert(key.to_string())) {
            return Err(source.error(Code::InvalidDeclaration));
        }
    }
    let json = matches!(body, AdmittedBody::Json(_));
    let raw = matches!(body, AdmittedBody::Raw(_) | AdmittedBody::Serialized(_));
    let list = match body {
        AdmittedBody::List(list) => Some(list),
        _ => None,
    };
    // An itemSchema describes the items of a sequential media type alone. A list of parts
    // is that of multipart content.
    let sequence = |key: &MediaType| {
        edition == Edition::OpenApi32
            && !raw
            && !list.is_some_and(|list| list.fits(&key.essence))
            && excluded_sequence(&key.essence)
    };
    let (selected, representation) = if let Some(selected) = &input.selection.media {
        let key = parse_media(selected, false).map_err(|e| source.error(e.code))?;
        let mut best = None;
        let mut tied = false;
        for (m, pattern) in &entries {
            if let Some(rank) = media_matches(pattern, &key) {
                if best.is_none_or(|(prev, _)| rank > prev) {
                    best = Some((rank, *m));
                    tied = false;
                } else if best.is_some_and(|(prev, _)| rank == prev) {
                    tied = true;
                }
            }
        }
        if tied {
            return Err(source.error(Code::AmbiguousSelection));
        }
        let representation = best.map(|(_, m)| m);
        if !decl.media_unrestricted && representation.is_none() {
            return Err(source.error(Code::InvalidSelection));
        }
        if representation.is_some() && sequence(&key) {
            return Err(source.error(Code::UnsupportedMedia));
        }
        (selected.trim().to_owned(), representation)
    } else if decl.media_unrestricted {
        if !json {
            return Err(source.error(Code::InvalidSelection));
        }
        ("application/json".into(), None)
    } else {
        if entries.is_empty() {
            return Err(source.error(Code::InvalidMedia));
        }
        if raw && entries.len() > 1 && entries.iter().any(|(_, key)| key.essence.contains('*')) {
            return Err(source.error(Code::AmbiguousSelection));
        }
        let mut candidates = entries.iter().filter(|(_, key)| {
            !sequence(key)
                && !key.essence.contains('*')
                && match body {
                    AdmittedBody::Raw(_) | AdmittedBody::Serialized(_) => true,
                    AdmittedBody::Json(_) => key.is_json(),
                    AdmittedBody::List(list) => list.fits(&key.essence),
                    _ => matches!(
                        key.essence.as_str(),
                        "multipart/form-data" | "application/x-www-form-urlencoded"
                    ),
                }
        });
        let prefer_application = json
            && candidates
                .clone()
                .any(|(_, key)| key.essence == "application/json");
        let mut candidates = candidates
            .by_ref()
            .filter(|(_, key)| !prefer_application || key.essence != "text/json");
        if let Some((m, _)) = candidates.next() {
            if candidates.next().is_some() {
                return Err(source.error(Code::AmbiguousSelection));
            }
            (m.media_type.clone(), Some(*m))
        } else if let [(m, key)] = entries.as_slice()
            && json
            && !sequence(key)
            && matches!(key.essence.as_str(), "*/*" | "application/*")
            && key.parameters().next().is_none()
        {
            ("application/json".into(), Some(*m))
        } else {
            return Err(
                source.error(if entries.iter().any(|(_, k)| k.essence.contains('*')) {
                    Code::InvalidSelection
                } else {
                    Code::UnsupportedMedia
                }),
            );
        }
    };
    if edition == Edition::Swagger20
        && source
            .get("in")
            .is_some_and(|v| v.as_str() == Some("formData"))
        && !matches!(
            parse_media(&selected, false)?.essence.as_str(),
            "application/x-www-form-urlencoded" | "multipart/form-data"
        )
    {
        return Err(source.error(Code::UnsupportedMedia));
    }
    if let AdmittedBody::Form(form) = body {
        let representation = representation.ok_or_else(|| source.error(Code::UnsupportedMedia))?;
        let (bytes, media) = crate::form::encode(
            form,
            representation,
            &selected,
            edition,
            &mut crate::form::Work::new(&operation.store.graph, limits, cancellation),
        )?;
        return Ok((Some(bytes), "form", Some(media)));
    }
    if let Some(list) = list {
        let representation = representation.ok_or_else(|| source.error(Code::UnsupportedMedia))?;
        let (bytes, media) = crate::form::encode_list(
            list,
            representation,
            &selected,
            edition,
            &mut crate::form::Work::new(&operation.store.graph, limits, cancellation),
        )?;
        return Ok((Some(bytes), "form", Some(media)));
    }
    let (bytes, kind) = match body {
        AdmittedBody::Absent | AdmittedBody::Form(_) | AdmittedBody::List(_) => unreachable!(),
        AdmittedBody::Json(v) => {
            if v.raw().len() > limits.body_bytes {
                return Err(v.locate(Diagnostic::limited(
                    LimitKind::BodyBytes,
                    limits.body_bytes,
                    v.raw().len(),
                )));
            }
            if !parse_media(&selected, false)?.is_json() {
                return Err(source.error(Code::UnsupportedMedia));
            }
            (Arc::<[u8]>::from(v.raw().as_bytes()), "json")
        }
        AdmittedBody::Raw(b) | AdmittedBody::Serialized(b) => (b.clone(), "raw"),
    };
    if bytes.len() > limits.body_bytes {
        return Err(
            Diagnostic::limited(LimitKind::BodyBytes, limits.body_bytes, bytes.len())
                .contextual(DiagnosticContext::CallerInput),
        );
    }
    Ok((Some(bytes), kind, Some(selected)))
}
/// Apply the coding a declared `Content-Encoding` field names to complete content.
fn encode_content(
    body: &mut Arc<[u8]>,
    coding: &str,
    limits: &Limits,
    cancellation: &crate::Cancellation,
) -> Result<(), Diagnostic> {
    if coding.eq_ignore_ascii_case("identity") {
        return Ok(());
    }
    if !coding.eq_ignore_ascii_case("gzip") {
        return Err(Diagnostic::new(Code::UnsupportedValue)
            .reasoned(DiagnosticReason::UnsupportedContentCoding));
    }
    // The default gzip header holds no time and no operating system.
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    for chunk in body.chunks(1 << 16) {
        cancellation.check()?;
        encoder.write_all(chunk).expect("a Vec accepts every write");
    }
    let bytes = encoder.finish().expect("a Vec accepts every write");
    if bytes.len() > limits.body_bytes {
        return Err(Diagnostic::limited(
            LimitKind::BodyBytes,
            limits.body_bytes,
            bytes.len(),
        ));
    }
    *body = bytes.into();
    Ok(())
}
type FieldIdentity = (ParameterLocation, String);
type FieldIndex = HashMap<FieldIdentity, usize>;

type HeldCredential<'a> = (&'a str, &'a Credential, Vec<String>);
fn held_credential<'a>(
    names: &mut dyn Iterator<Item = &'a str>,
    origin: &str,
    input: &'a Input,
    source: &Value,
) -> Result<Option<HeldCredential<'a>>, Diagnostic> {
    let mut held = names.filter_map(|name| {
        let credential = input.credentials.get(name)?;
        let grants: Vec<_> = credential
            .origins
            .iter()
            .filter_map(|s| uri::origin(s).ok())
            .collect();
        grants
            .iter()
            .any(|s| s == origin)
            .then_some((name, credential, grants))
    });
    let Some((name, credential, mut origins)) = held.next() else {
        return Ok(None);
    };
    for (other, candidate, grants) in held {
        if credential.value != candidate.value {
            return Err(source.error(Code::CredentialCollision).reasoned(
                DiagnosticReason::ConflictingCredentials {
                    first: name.into(),
                    second: other.into(),
                },
            ));
        }
        origins.retain(|s| grants.contains(s));
    }
    Ok(Some((name, credential, origins)))
}
/// How a scheme writes its credential in its field. Only Swagger 2.0 keeps a parameter that
/// shares the field of a scheme other than an API key.
fn credential_form(root: &Value, name: &str) -> &'static str {
    let ty = root
        .get("securityDefinitions")
        .filter(|_| matches!(Edition::detect(root), Ok(Edition::Swagger20)))
        .and_then(|schemes| schemes.get(name)?.get("type"));
    match ty.as_ref().and_then(Value::as_str) {
        Some("basic") => "basic",
        Some("oauth2") => "bearer",
        _ => "key",
    }
}
/// The value of a credential's field, or why the credential is not one of this form.
fn credential_text(form: &str, value: &CredentialValue) -> Result<String, CredentialReason> {
    match (form, value) {
        ("basic", CredentialValue::Basic { username, password }) => {
            if username.contains(':')
                || username
                    .chars()
                    .chain(password.chars())
                    .any(char::is_control)
            {
                return Err(CredentialReason::Malformed);
            }
            Ok(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(format!("{username}:{password}").as_bytes())
            ))
        }
        ("bearer", CredentialValue::Bearer(s)) => {
            let unpadded = s.trim_end_matches('=');
            if unpadded.is_empty()
                || !unpadded
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
            {
                return Err(CredentialReason::Malformed);
            }
            Ok(format!("Bearer {s}"))
        }
        ("key", CredentialValue::ApiKey(value)) => Ok(value.clone()),
        _ => Err(CredentialReason::WrongKind),
    }
}
/// The credential that the elected ones of `schemes` supply to the parameter or form member
/// they share.
fn granted<'a>(
    schemes: &'a [String],
    elected: &dyn Fn(&str) -> bool,
    origin: &str,
    input: &'a Input,
    (root, node): (&Value, &Value),
) -> Result<(&'a str, String, Vec<String>), Diagnostic> {
    let names = || schemes.iter().map(String::as_str).filter(|n| elected(n));
    let held = held_credential(&mut names(), origin, input, node)?;
    let refuse = |code, scheme: &str| {
        node.error(code).contextual(DiagnosticContext::Credential {
            scheme: scheme.into(),
        })
    };
    let (name, credential, origins) = held.ok_or_else(|| {
        let code = if names().any(|n| input.credentials.contains_key(n)) {
            Code::CredentialOrigin
        } else {
            Code::MissingCredential
        };
        refuse(code, names().next().unwrap_or(&schemes[0]))
    })?;
    let text = credential_text(credential_form(root, name), &credential.value).map_err(|why| {
        refuse(Code::InvalidCredential, name).reasoned(DiagnosticReason::Credential(why))
    })?;
    Ok((name, text, origins))
}
struct SecurityFields<'a> {
    shared: &'a FieldIndex,
    published: &'a HashSet<FieldIdentity>,
    fixed_query_names: &'a HashSet<String>,
    headers: &'a mut Vec<Header>,
    query: &'a mut Vec<(String, String)>,
    cookies: &'a mut Vec<(String, String)>,
}
/// The elected security alternative, or none when the operation declares none.
/// Multiple alternatives require an explicit election.
fn elect_security(
    root: &Value,
    requirements: Option<&Value>,
    selection: Option<usize>,
) -> Result<Option<Value>, Diagnostic> {
    let count = requirements
        .map(|v| {
            v.elements()
                .map(|i| i.len())
                .ok_or_else(|| v.error(Code::InvalidDeclaration))
        })
        .transpose()?
        .unwrap_or(0);
    match (count, selection) {
        (0, None) => Ok(None),
        (1, None) => Ok(requirements.and_then(|v| v.at(0))),
        (_, Some(i)) => requirements
            .and_then(|v| v.at(i))
            .map(Some)
            .ok_or_else(|| root.error(Code::InvalidSelection)),
        _ => Err(requirements.unwrap().error(Code::AmbiguousSelection)),
    }
}
fn apply_security(
    graph: &crate::graph::Graph,
    root: &Value,
    choice: Option<&Value>,
    target: &str,
    input: &Input,
    fields: SecurityFields<'_>,
    limits: &Limits,
) -> Result<Vec<AppliedCredential>, Diagnostic> {
    let SecurityFields {
        shared,
        published,
        fixed_query_names,
        headers,
        query,
        cookies,
    } = fields;
    let Some(choice) = choice else {
        return Ok(vec![]);
    };
    let entries = choice
        .members()
        .ok_or_else(|| choice.error(Code::InvalidDeclaration))?;
    if entries.len() > limits.reference_steps {
        return Err(choice.locate(Diagnostic::limited(
            LimitKind::InputCount,
            limits.reference_steps,
            entries.len(),
        )));
    }
    if entries.len() > limits.descriptor_work {
        return Err(choice.locate(Diagnostic::limited(
            LimitKind::DescriptorWork,
            limits.descriptor_work,
            entries.len(),
        )));
    }
    // A Security Requirement Object is a map, so its member order carries no
    // meaning. Apply schemes in ascending name order; the request then does not
    // depend on how the document was serialized.
    let mut entries: Vec<_> = entries.collect();
    entries.sort_unstable_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    let mut work = DescriptorWork::new(limits);
    let origin = uri::origin(target)?;
    let mut applied = Vec::with_capacity(entries.len());
    let mut groups = Vec::with_capacity(entries.len());
    let mut indices = HashMap::new();
    for (scheme_name, scopes) in entries {
        if scopes.kind() != ValueKind::Array {
            return Err(scopes.error(Code::InvalidDeclaration));
        }
        // Each name must correspond to a declared scheme (OAS 3.1.2 §4.8.30), so an
        // alternative naming another cannot be elected.
        let source = security_source(graph, root, scheme_name, &scopes)?.ok_or_else(|| {
            scopes
                .error(Code::InvalidDeclaration)
                .reasoned(DiagnosticReason::UndefinedSecurityScheme)
        })?;
        let scheme = work
            .resolve(graph, &source, ReferenceKind::SecurityScheme)?
            .target;
        let kind = security_mechanism(&scheme, Edition::detect(root)?)?;
        if matches!(
            kind,
            SecurityMechanism::Unsupported | SecurityMechanism::MutualTls
        ) {
            return Err(scheme.error(Code::UnsupportedSecurity));
        }
        if scopes.elements().unwrap().any(|v| v.as_str().is_none()) {
            return Err(scopes.error(Code::InvalidDeclaration));
        }
        let (location, name, form) = match kind {
            SecurityMechanism::ApiKey => (
                ParameterLocation::parse(string_value(&scheme, "in")?.as_str().unwrap()).unwrap(),
                required_string(&scheme, "name")?,
                "key",
            ),
            SecurityMechanism::Basic => {
                (ParameterLocation::Header, "Authorization".into(), "basic")
            }
            _ => (ParameterLocation::Header, "Authorization".into(), "bearer"),
        };
        let index = *indices
            .entry(field_identity(location, &name))
            .or_insert_with(|| {
                groups.push((scheme.clone(), location, name, form, Vec::new()));
                groups.len() - 1
            });
        let group = &mut groups[index];
        if group.3 != form {
            return Err(scheme.error(Code::CredentialCollision));
        }
        group.4.push(scheme_name);
    }
    for (scheme, location, name, form, aliases) in groups {
        let field = field_identity(location, &name);
        if shared.contains_key(&field) || published.contains(&field) {
            continue;
        }
        let (scheme_name, credential, origins) =
            held_credential(&mut aliases.iter().copied(), &origin, input, &scheme)?.ok_or_else(
                || {
                    scheme.error(
                        if aliases.iter().any(|n| input.credentials.contains_key(*n)) {
                            Code::CredentialOrigin
                        } else {
                            Code::MissingCredential
                        },
                    )
                },
            )?;
        let value = credential_text(form, &credential.value).map_err(|reason| {
            scheme
                .error(Code::InvalidCredential)
                .reasoned(DiagnosticReason::Credential(reason))
                .contextual(DiagnosticContext::Credential {
                    scheme: scheme_name.to_owned(),
                })
        })?;
        let carrier = match location {
            ParameterLocation::Header => {
                if headers.iter().any(|h| h.name().eq_ignore_ascii_case(&name)) {
                    return Err(scheme.error(Code::CredentialCollision));
                }
                headers.push(Header::sensitive(&name, value.as_bytes()));
                Carrier::Header(name)
            }
            ParameterLocation::Query => {
                if name.is_empty() || name.contains('%') && uri::percent_decode(&name).is_err() {
                    return Err(scheme.error(Code::InvalidQuery));
                }
                if fixed_query_names.contains(&name) {
                    return Err(scheme.error(Code::CredentialCollision));
                }
                if !name.bytes().all(token) {
                    return Err(scheme.error(Code::InvalidQuery));
                }
                query.push((uri::encode(&name), uri::encode(&value)));
                Carrier::Query {
                    pairs: vec![(uri::encode(&name), uri::encode(&value))],
                }
            }
            // The server reads a cookie's name and value as they are (RFC 6265 §4.1.1),
            // so the key is sent unchanged or not at all.
            ParameterLocation::Cookie => {
                if !cookie_name(&name) || !cookie_value(value.as_bytes()) {
                    return Err(scheme.error(Code::InvalidHeader));
                }
                cookies.push((name, value));
                Carrier::Cookie
            }
            ParameterLocation::Path | ParameterLocation::QueryString => unreachable!(),
        };
        applied.push(AppliedCredential {
            scheme: scheme_name.to_owned(),
            carrier,
            origins,
        });
    }
    Ok(applied)
}
impl PreparedRequest {
    /// Selected HTTP method.
    pub fn method(&self) -> Method {
        self.method.clone()
    }
    /// Whether a required header parameter makes the transport send Content-Length, even
    /// without a body.
    pub fn requires_content_length(&self) -> bool {
        self.requires_content_length
    }
    /// Exact resolved transport target. May contain query credentials; do not log indiscriminately.
    pub fn target(&self) -> &str {
        &self.target
    }
    /// Ordered complete header lines. Sensitive fields remain available for actual dispatch.
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }
    /// Names of the security schemes whose credentials this request carries, in
    /// ascending order. Includes a scheme whose field a parameter supplies, with the
    /// caller's own value too. A literal query pair of the Paths key is part of the
    /// description, so it satisfies its scheme and is not listed.
    ///
    /// A request derived by [`follow_redirect`](Self::follow_redirect) lists only
    /// the credentials it still carries: header and cookie credentials while it
    /// keeps their fields, so not after a hop to another origin, and a query
    /// credential while a pair of its target's query percent-decodes to the key's
    /// name and value. The names identify schemes, not values; they are safe to log.
    pub fn credential_schemes(&self) -> &[String] {
        &self.credential_schemes
    }
    /// Finite shared payload, distinct from absence. Clone the Arc to retain bytes
    /// without retaining the operation and source graph or copying the payload.
    pub fn body(&self) -> Option<&Arc<[u8]>> {
        self.body.as_ref()
    }
    /// Payload category: absent, json, raw or form.
    pub fn body_kind(&self) -> &'static str {
        self.body_kind
    }
    /// Operation owner retained by this request.
    pub fn operation(&self) -> Operation {
        self.operation.clone()
    }
    /// Whether the operation holds a `$ref`, which this request ignores. Its author may
    /// have declared parameters, servers, security or a body where the reference points,
    /// and this request lacks them. Show this before sending.
    pub fn ignored_reference(&self) -> bool {
        self.operation.value().get("$ref").is_some()
    }
    /// Match the exact status, then range, then default response declaration.
    pub fn response_declaration(&self, status: u16) -> Option<(&str, Value)> {
        let declarations = self
            .compiled
            .request
            .get()
            .expect("prepared request declarations")
            .as_ref()
            .expect("successful request declarations");
        response_for_status(&declarations.responses, status).map(|(k, v)| (k.as_str(), v.clone()))
    }
}

impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selection")
            .field("server", &self.server)
            .field("security", &self.security)
            .field("variable_count", &self.variables.len())
            .field("has_media", &self.media.is_some())
            .field("has_base_url", &self.base_url.is_some())
            .finish()
    }
}
impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Input")
            .field("parameter_count", &self.parameters.len())
            .field("header_count", &self.headers.len())
            .field("credential_count", &self.credentials.len())
            .finish()
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => f.write_str("Body::Absent"),
            Self::List(_) => f.write_str("Body::List([redacted])"),
            Self::Json(v) => f.debug_tuple("Body::Json").field(&v.raw().len()).finish(),
            Self::Raw(b) => f.debug_tuple("Body::Raw").field(&b.len()).finish(),
            Self::Serialized(b) => f.debug_tuple("Body::Serialized").field(&b.len()).finish(),
            Self::Form(form) => f.debug_tuple("Form").field(&form.len()).finish(),
        }
    }
}

#[cfg(test)]
mod parameter_work_tests {
    use super::*;
    use crate::{Cancellation, Document};

    use serde_json::json;

    thread_local! {
        pub(super) static CHECKPOINTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn document(n: usize, swagger: bool, limits: Limits) -> Document {
        let parameters: Vec<_> = (0..n)
            .map(|i| {
                if swagger {
                    json!({"in":"query","name":format!("p{i}"),"type":"string"})
                } else {
                    json!({"in":"query","name":format!("p{i}"),"schema":{"type":"string"}})
                }
            })
            .collect();
        let mut source =
            json!({"paths":{"/":{"get":{"operationId":"read","parameters":parameters}}}});
        if swagger {
            source["swagger"] = json!("2.0");
            source["schemes"] = json!(["https"]);
            source["host"] = json!("api.example");
        } else {
            source["openapi"] = json!("3.1.2");
            source["servers"] = json!([{"url":"https://api.example"}]);
        }
        Document::parse(source.to_string(), None, limits).unwrap()
    }

    #[test]
    fn swagger_pair_sink_can_stop_before_an_invalid_later_item() {
        let source = json!({"swagger":"2.0","host":"api.example","schemes":["https"],
            "paths":{"/":{"get":{"operationId":"read","parameters":[{"in":"query","name":"q","type":"array","collectionFormat":"multi","items":{"type":"string"}}]}}}});
        let doc = Document::parse(source.to_string(), None, Limits::default()).unwrap();
        let op = doc.operation_id("read").unwrap();
        let mut work = DescriptorWork::new(&doc.0.limits);
        let params = op
            .parameter_declarations(&HashSet::new(), &mut work)
            .unwrap();
        let data = Value::parse(r#"["x","y",{}]"#, Limits::default()).unwrap();
        let mut seen = 0;
        let result = walk_parameter(&data, &params[0], None, 1024, &mut |event| {
            if matches!(event, crate::style::Event::Begin(_)) {
                seen += 1;
                if seen == 2 {
                    return Err(Diagnostic::new(Code::Cancelled));
                }
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err().code(), Code::Cancelled);
        assert_eq!(seen, 2);
    }

    #[test]
    fn parameter_identity_and_declaration_work_is_linear() {
        for n in [1_000, 2_000, 4_000, 8_000] {
            let doc = document(n, false, Limits::default());
            let op = doc.operation_id("read").unwrap();
            let mut work = DescriptorWork::new(&doc.0.limits);
            let parameters = op
                .parameter_declarations(&HashSet::new(), &mut work)
                .unwrap();
            // One reference visit, one map operation and one declaration visit
            // per authored parameter. There is no pairwise parameter search.
            assert_eq!(parameters.len(), n);
            assert_eq!(work.usage.references, 3 * n);
            assert!(work.usage.nodes <= 16 * n);
            println!(
                "N={n}: descriptor_work={}, nodes={}",
                work.usage.references, work.usage.nodes
            );
        }
    }

    #[test]
    fn cold_cancellation_stops_at_a_work_boundary_and_does_not_poison_cache() {
        let n = 8_000;
        let doc = document(n, false, Limits::default());
        let op = doc.operation_id("read").unwrap();
        let cancel = Cancellation::default();
        CHECKPOINTS.with(|count| count.set(0));
        let guard = crate::schema::cancel_after_for_test(1_000);
        let error = op
            .prepare_with_cancellation(&Input::default(), &cancel)
            .unwrap_err();
        assert_eq!(error.code(), Code::Cancelled);
        assert_eq!(CHECKPOINTS.with(|count| count.get()), 1_000);
        assert!(op.record().compiled.get().is_none());
        drop(guard);

        CHECKPOINTS.with(|count| count.set(0));
        op.prepare(&Input::default()).unwrap();
        assert!(CHECKPOINTS.with(|count| count.get()) > n);
        let compiled = op
            .record()
            .compiled
            .get()
            .unwrap()
            .as_ref()
            .unwrap()
            .clone();
        CHECKPOINTS.with(|count| count.set(0));
        let first = op.parameters().unwrap();
        let first_cached = op.compiled(&Cancellation::default()).unwrap();
        let second = op.clone().parameters().unwrap();
        let second_cached = op.compiled(&Cancellation::default()).unwrap();
        assert!(Arc::ptr_eq(
            &first_cached.parameters,
            &second_cached.parameters
        ));
        assert!(Arc::ptr_eq(&first_cached.parameters, &compiled.parameters));
        assert_eq!(CHECKPOINTS.with(|count| count.get()), 0);
        assert_eq!(first.len(), n);
        assert_eq!(second.len(), first.len());
        for (first, second) in first.iter().zip(&second) {
            assert_eq!(
                first.authored().source_context(),
                second.authored().source_context()
            );
            assert_eq!(first.authored().location(), second.authored().location());
        }
        assert_eq!(compiled.parameters.len(), first.len());
        for (parameter, cached) in first.iter().zip(compiled.parameters.iter()) {
            assert_eq!(
                parameter.authored().source_context(),
                cached.authored().source_context()
            );
            assert_eq!(
                parameter.authored().location(),
                cached.authored().location()
            );
        }
    }

    #[test]
    fn request_compilation_cancellation_keeps_only_completed_parameters() {
        let doc = document(8_000, true, Limits::default());
        let op = doc.operation_id("read").unwrap();
        let parameters = op.parameters().unwrap();
        let compiled = op.record().compiled.get().unwrap().as_ref().unwrap();
        let cached_parameters = compiled.parameters.clone();
        assert!(compiled.request.get().is_none());
        let cancel = Cancellation::default();
        let guard = crate::schema::cancel_after_for_test(1_000);
        CHECKPOINTS.with(|count| count.set(0));
        assert_eq!(
            op.prepare_with_cancellation(&Input::default(), &cancel)
                .unwrap_err()
                .code(),
            Code::Cancelled
        );
        assert_eq!(CHECKPOINTS.with(|count| count.get()), 1_000);
        assert!(compiled.request.get().is_none());
        assert!(Arc::ptr_eq(
            &cached_parameters,
            &op.compiled(&Cancellation::default()).unwrap().parameters
        ));
        drop(guard);
        op.prepare(&Input::default()).unwrap();
        assert!(compiled.request.get().unwrap().is_ok());
        CHECKPOINTS.with(|count| count.set(0));
        let after = op.parameters().unwrap();
        let after_cached = op.compiled(&Cancellation::default()).unwrap();
        assert!(Arc::ptr_eq(&cached_parameters, &after_cached.parameters));
        assert_eq!(CHECKPOINTS.with(|count| count.get()), 0);
        assert_eq!(parameters.len(), after.len());
        for (before, after) in parameters.iter().zip(after) {
            assert_eq!(
                before.authored().source_context(),
                after.authored().source_context()
            );
            assert_eq!(before.authored().location(), after.authored().location());
        }
    }

    #[test]
    fn cached_parameters_resume_the_aggregate_request_budget() {
        let doc = document(
            1,
            false,
            Limits {
                descriptor_work: 4,
                ..Limits::default()
            },
        );
        let source = doc.root().raw().to_owned();
        let mut source: serde_json::Value = serde_json::from_str(&source).unwrap();
        source["paths"]["/"]["get"]["responses"] = json!({"200":{"description":"ok"}});
        let doc = Document::parse(source.to_string(), None, doc.0.limits.clone()).unwrap();
        let op = doc.operation_id("read").unwrap();
        assert_eq!(op.parameters().unwrap().len(), 1);
        let error = op.prepare(&Input::default()).unwrap_err();
        assert_eq!(error.code(), Code::Limit);
        assert_eq!(
            error.reason(),
            Some(&DiagnosticReason::Limit {
                kind: LimitKind::DescriptorWork,
                maximum: 4,
                actual: 5,
            })
        );
        assert_eq!(op.parameters().unwrap().len(), 1);
    }
}
