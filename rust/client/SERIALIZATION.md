# Logical parameter and form serialization

Parameters and applicable form encodings share one private traversal of scalar,
array and flat-object values. Use `.parameter(...)` and `.form(...)` for checked
Serde input, `.parameter_exact(...)` for an exact parameter, and `.form_fields(...)`
for explicit exact fields or files. The library owns framing; no template or wire-string
constructor is needed. Names, data and structural separators are distinct atoms.

The implemented style profile is:

| Location | Styles and logical values |
| --- | --- |
| Path | `simple`, `label`, `matrix`: scalars, scalar arrays and flat objects |
| Header | `simple`: scalars, scalar arrays and flat objects |
| Query | `form`, `deepObject`, and `spaceDelimited`/`pipeDelimited` arrays or flat objects |
| Cookie | `form` with the edition's applicable flag rules; names unchanged |
| Named forms | `form`, `deepObject`, and `spaceDelimited`/`pipeDelimited`, subject to edition applicability |

`deepObject` always expands its members. A scalar uses the parameter name, but
OpenAPI 3.2 admits only an object there.
For nested query or form data, `RequestBuilder::array_format` (immediately after the query input) and
`FormField::array_format` accept `ArrayFormat::{Brackets, Indices, Repeat, Comma}`.
Brackets and indices preserve nested records. Repeat and comma require scalar items.
The field name follows the selected style, then each nested object member adds
`[key]`. Object members are ordered by UTF-16 code units. Styled numbers use
plain decimal notation. A nested null or empty collection with no representation refuses.
OpenAPI 3.0 and 3.1 preserve repeated emitted names in order. OpenAPI 3.2 refuses
a query, cookie or form name emitted by different fields.

A style parameter value that is null, an empty array or an empty object is
undefined ([RFC6570 §2.3](https://www.rfc-editor.org/rfc/rfc6570#section-2.3)),
and an expansion leaves it out ([§3.2.1](https://www.rfc-editor.org/rfc/rfc6570#section-3.2.1)),
as OAS 3.1.2 Appendix C.4.3 shows for an empty object. An optional parameter with
such a value is omitted from the request; a required one refuses with
`MissingInput`. An empty string is defined: empty scalar label and matrix fragments
are `.` and `;name`, and an empty form value is `name=`. A collection holding null
refuses, since its member has no expansion. Empty form collections emit nothing.
Completed path segments equal to `.` or `..` still refuse before dispatch. A content
parameter's value is its representation, so JSON `null`, `[]` and `{}` are sent.

Read `Parameter::array_formats`, `BodyFieldDescription::array_formats` or
`Operation::querystring_array_formats` to offer choices for the declared shapes.
A fixed style refuses a choice. Otherwise a flat value uses its own style even
when the caller selected a format for a nested value of the same field.
For an OpenAPI 3.2 whole query declared as form-urlencoded, use
`RequestBuilder::querystring_fields`. For a JSON media type use
`parameter(ParameterLocation::QueryString, "filter", &value)` with the declared
name in place of `filter`. An object `{"a":1}` gives `?%7B%22a%22%3A1%7D`.
JSON null gives `?null`. A string for `text/plain`, `text/*` or `*/*` is sent the same
way: `a=b` gives `?a%3Db`, and an empty string `?` alone. An omitted optional parameter
leaves independent query pairs alone. A supplied value of these types cannot share its
query with a fixed pair or a query API key.

Some formats do their own percent-encoding ([OAS 3.2.1 §4.12.4](https://spec.openapis.org/oas/v3.2.1.html#parameter-object)),
and a description does not say which. `RequestBuilder::encoded_querystring` sends such a
whole query as it is, with an apostrophe as `%27`, the URL Standard's spelling. It must match
[RFC3986 §3.4](https://www.rfc-editor.org/rfc/rfc3986#section-3.4)'s `query`: a space, a `#` or
an incomplete percent triplet refuses with `UnsupportedValue`.

A Swagger 2.0 array is joined by its `collectionFormat`, and an array inside it by that of
the Items Object at its depth, `csv` by default: `[["a","b"],["c"]]` is `a%7Cb,c` under `csv`
with `pipes` inside. An inner array of several items refuses with `AmbiguousStyleDelimiter`
when an array around it has the same separator, since the two would run together.

A 3.2 part can carry an object as a URL-encoded form with its own named encoding
rules, or an array as `multipart/*` parts with positional rules. For a named field
the outer array supplies occurrences, and each inner array the positions in one part.
For example, `[[1]]` can carry one JSON number in one mixed part. `[1]` lacks the
inner array. [Lists of parts and nested content](FORMS.md) has the rules, also for a
body that is itself a list. Another nesting level remains unsupported.
A form-data part leaves out any other header its Encoding Object declares, as
RFC 7578 §4.8 says, also when it is required. See the [form tests](tests/forms.rs).
See [the serialization policies](https://github.com/openbindings/openapi-client/blob/main/docs/policies.md#cp27).

```rust
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, exact::*, form::*, graph::*, inspect::*, schema::*, source::*, transport::*};
# fn request(operation: &Operation) -> Result<PreparedRequest, Diagnostic> {
let metadata = std::collections::BTreeMap::from([("order", "o 7"), ("source", "web")]);
operation.request()
    .parameter(ParameterLocation::Query, "metadata", &metadata)
    .prepare()
# }
```

For a `deepObject` declaration this emits
`metadata%5Border%5D=o%207&metadata%5Bsource%5D=web`. The
[stripe_metadata example](examples/stripe_metadata.rs) reads an unchanged provider
file, supplies dummy credentials and prepares two actual operations without
network dispatch.

Style-based URI spaces use `%20`; content-based query parameters and URL forms use `+`. This is a
canonical spelling policy: older `+` style output decoded to the same spaces.
A collection comma stays `,`; a comma inside its data is `%2C`. Content-based
forms retain the WHATWG-compatible tuple encoding profile, including `%7E` for
`~` and literal `*`; default style expansion uses literal `~` and `%2A`.

A cookie name is sent as it is, because a server matches cookie names exactly
([RFC6265 §4.1.1](https://www.rfc-editor.org/rfc/rfc6265#section-4.1.1)). That holds
for a declared name, for the member names of an exploded object and for an API key's
name; a name that is not a token refuses with `InvalidHeader`. Only a name that is
written must be a token: an exploded object writes its members' names, not the declared
one. A `form` cookie value is
percent-encoded as in a URI, which is what `form` (RFC 6570) defines; a value to send
unchanged is a `content` parameter, below. Under 3.0 and 3.1, `form` without explosion
joins an array's members, or an object's names and values, with commas, which are not
cookie-octets, so such a value refuses with `InvalidHeader`, located at the value; OAS
3.1.2 Appendix D.1 calls `form` with several values always incorrect for a cookie. A
comma inside data is percent-encoded and stays valid. An API key's cookie value is the key
unchanged, so it must be a cookie-value (cookie-octets, optionally in double quotes) or
the request refuses with `InvalidHeader`.

A header parameter or header API key named `Cookie` supplies the whole field. A request
has one `Cookie` field ([RFC6265 §5.4](https://www.rfc-editor.org/rfc/rfc6265#section-5.4)),
so that value goes first in it, unchanged, and any cookie pairs follow after `; `.

A `simple` header value is written as it is, with no percent-encoding, in every edition.
OAS 3.1.2 forbids percent-encoding a header value (§4.8.12.2.2), and its Appendix D.1
records that percent-encoding was never intended to apply to headers. OAS 3.0.4 still
describes it for a `schema` header, but the client follows the later correction there
as well, so `W/"a+b="` is sent unchanged rather than as `W%2F%22a%2Bb%3D%22`. The value
must still be a valid field value ([RFC9110 §5.5](https://www.rfc-editor.org/rfc/rfc9110#section-5.5)),
or the request refuses with `InvalidHeader`.

`allowReserved` applies to query in 3.0/3.1 and additionally path and form-style
cookies in 3.2. Our component-safe expansion preserves applicable reserved data
and valid `%HH` triples, including hex case. Invalid percent signs become `%25`.
It protects raw query/form `#[]&=+`, path `/?#[]`, cookie separators, and matrix framing. A comma that the active style would join as data and delimiter refuses. Query and form names always remain logical
names: `%74oken` is encoded as `%2574oken`, never silently renamed `token`. A
generated name such as `meta[x]`
participates in the same credential collision check as an authored name.
Percent triples are not decoded while constructing a request.

Brackets inside a deepObject base/member name require an additional convention
and refuse with `AmbiguousStyleDelimiter`. This is an interoperability policy,
not schema validation. Refusals retain caller context and declaration/value source
owners, and contain no values or secret material in their reason variants.

Exploded label collections reject raw `.` in members/keys: the dot is both data
and structural framing in that context. Non-exploded labels and scalar dots are
supported. Space/pipe styles reject their raw delimiter in members/keys. URI
values with reserved expansion also reject active `%20` or `%7C`/`%7c` delimiters;
without that expansion the percent sign is encoded as data. Names never receive
reserved-triplet privileges. This policy does not recursively decode percent
triples or infer a service's custom delimiter convention.

A content parameter must declare exactly one media entry. It is a concrete type, or
`*/*` or `text/*` without parameters, which is read as `text/plain`. JSON media
(`application/json`, or any type whose subtype ends in the `+json` suffix such as
`model/gltf+json`, per [RFC6839 §3.1](https://www.rfc-editor.org/rfc/rfc6839#section-3.1))
accepts any exact JSON value, preserving
numeric tokens and whitespace inside the value. `text/plain` accepts scalar
string/number/boolean data. Only UTF-8 is supported. Query content uses tuple
encoding; path content uses percent-encoded data without style framing; header
content remains literal UTF-8 with header-injection checks. Cookie content is the
representation unchanged, as OAS recommends for a cookie that percent-encoding does not
suit (§4.8.12.2.3, Appendix D.1); one that is not a cookie-value refuses with
`InvalidHeader`. JSON null is supported; text null and containers are not coerced.
Schema-only style flags do not govern content parameters. This client writes no other
type: a logical value for one refuses with `UnsupportedParameter`.
`RequestBuilder::serialized_parameter` takes the content as bytes instead, under any type,
and encodes them for their place as above. A header takes UTF-8 text without a line break.

Content codecs do not evaluate the payload schema. An opaque schema reference
does not block these codecs. An actual OAS 3.2 Media Type reference uses the same
snapshot-bound resource-need recovery path as other protocol references. The
[structured_parameters example](examples/structured_parameters.rs) prepares
matrix, pipe and exact JSON content parameters without network dispatch.

Multipart data remains literal, including percent triples, spaces and Unicode.
OAS 3.0 ignores multipart style fields; 3.1/3.2 apply them without URI escaping,
in a part that carries no Content-Type.
OAS 3.2 expands outer named arrays before applying the encoding to each item.
Exact JSON part tokens and exact numbers retain their existing representation.
No defaults, schema branches, content codings or implicit fetches are introduced.

Parameter output is counted before allocation, bounded by target/header/input
limits and checked for cancellation during traversal and encoding. Forms retain
independent metadata, work, parts and complete-body limits. `form_work` does not
limit parameters. Security, origin scoping and the no-replay transport contract
remain in the shared preparation path. See [FORMS.md](FORMS.md) and
[GRAPH.md](GRAPH.md) for their separate limitations.

Sources: [3.0.4](https://spec.openapis.org/oas/v3.0.4.html#parameter-object),
[3.1.2](https://spec.openapis.org/oas/v3.1.2.html#parameter-object),
[3.2.1](https://spec.openapis.org/oas/v3.2.1.html#parameter-object),
[OAS encoding guidance](https://spec.openapis.org/oas/v3.2.1.html#appendix-e-percent-encoding-and-form-media-types),
[RFC6570](https://www.rfc-editor.org/rfc/rfc6570.html).

The finite shape/codec profile, escaping spellings and ambiguous-delimiter
refusals are client policies. Matrix rows T01 and T02 in
[CAPABILITIES.md](CAPABILITIES.md) link those policies and existing test vectors.
