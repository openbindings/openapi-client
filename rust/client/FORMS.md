# Finite named form profile

`RequestBuilder::form(&model)` checks a Serde object/map immediately and uses its
ordered members as logical fields. `form_fields(..)` accepts explicit
`form::FormField::value`, `exact`, `part` or `parts` inputs for reusable exact values
and finite files. `Part` is name-free; `parts` borrows a slice of Parts.
No network or filesystem work occurs in these constructors. Prepared wire bytes
enter the same media/security/header checks and invocation lifecycle as JSON/raw
bodies. Missing credentials or unsupported security still refuse before dispatch;
no retry or replay is introduced. `raw_body(..)` remains the explicit finite escape
hatch with existing media election and final header checks.

A declared `Content-Encoding` parameter applies to the content the client writes: JSON,
forms, and the bytes given to `serialized_body(..)`. `gzip` compresses the complete
content, with no time and no operating system in the output, and `identity` leaves it as
it is. Another value refuses with `UnsupportedContentCoding`. Content given to
`raw_body(..)` is already encoded, so it and the value are sent as they are. Empty or
absent content is left alone.

A URL-encoded field with a list of concrete media types uses their common
representation when all entries write the value alike. Use `Part::media_type`
for a range or for alternatives with different representations. Multipart parts
with a declared non-identity transfer coding carry the supplied text and one
`Content-Transfer-Encoding` header. The identity codings `7bit`, `8bit` and
`binary` send a `Part::bytes` payload unchanged. For a text value, supply canonical Base64.
For example, `"dGVzdA=="` sends the four bytes of `test`.

## Lists of parts and nested content

OpenAPI 3.2 also describes multipart content by position. `RequestBuilder::multipart(parts)`
sends unnamed `Part`s under any `multipart/*` type but form data, and `form_items(fields)`
sends form data as an ordered list whose names may repeat. Each part takes the
`prefixEncoding` entry at its index or `itemEncoding`, and the schemas at its index in
`schema` beside `itemSchema`. A list keeps every value: an array is one part, a null is sent
as JSON or refused, and a style that would split, rename or drop a value refuses. So do schemas
that have no type in common. An entry without a part says nothing. `form_fields(..)` is always
an object, which has no positions.

Named fields are therefore sent whatever schema the body has. OpenAPI 3.2 §4.14.5.2 says that
a `prefixEncoding` or `itemEncoding` entry without a corresponding item is ignored. For
`itemSchema`, and for a `schema` that is an array, it says nothing about named fields, and this
is the client's reading: a schema chooses between object and array only when a body is read, and
the client does not check values against schemas. What `itemSchema` says of a member `a` applies
to an item `a` of `form_items(..)` and not to a field `a` of `form_fields(..)`, so the same value
can be sent under another media type. Use `form_items(..)` for types by position.

An unnamed part carries `Content-Type`, a settled `Content-Transfer-Encoding`, and the
headers its Encoding Object declares and `Part::header(name, value)` gives a value, written
as a header parameter is. A required one without a value refuses. It has no file name.
[RFC 2046 §4.1.2](https://www.rfc-editor.org/rfc/rfc2046#section-4.1.2) reads its text as
US-ASCII, so `text/plain`, `text/xml` and `text/xml-external-parsed-entity` with other
characters gain `; charset=utf-8`. Another text type needs the charset in its declaration.

A part whose media type is `multipart/*` or URL-encoded holds content of its own, described
by its Encoding Object's `encoding`, `prefixEncoding` and `itemEncoding`. Supply an array or
an object, or `Part::multipart`, `Part::form_fields` or `Part::form_items` where an inner
part needs a media type, a header or an array format. A field of a URL-encoded form or of a
whole query holds a URL-encoded form in the same way, encoded again as one value. One level
nests, and every level shares the limits below. Nested content gets no made-up file name.

## Edition interpretation

The client applies the latest published clarification in each supported minor
family: Swagger 2.0, OAS 3.0.4, 3.1.2 and 3.2.1. Authored patch spelling is retained;
there is no document retagging. OAS [versioning](https://spec.openapis.org/oas/v3.1.2.html#versions)
says tooling should not distinguish patch versions. This policy resolves the
internally inconsistent default-content-type prose in 3.1.0 using 3.1.2.

- Swagger 2.0 uses `formData`, `consumes`, primitive/file types and array
  `collectionFormat` (`csv`, `ssv`, `tsv`, `pipes`, `multi`), also for an array inside
  an array. Protocol-required
  fields are enforced. File resources require multipart for this lossless profile;
  arrays of `type: file` are not fabricated as valid Swagger Items Objects.
- OAS 3.x keeps each media schema/encoding independently. With no applicable
  explicit style fields, content-based encoding uses declared/elected media or
  the edition's schema-driven defaults. `form` style supports scalar values,
  flat objects and scalar arrays. A caller can select an array convention for nested values.
  A scalar under `deepObject` uses the field name.
  `spaceDelimited` and `pipeDelimited` support arrays and flat objects with
  `explode: false`, subject to the 3.2 outer-item rule below.
  Component-safe reserved expansion and the shared name/data rules are documented
  in [SERIALIZATION.md](SERIALIZATION.md). OAS 3.0 ignores multipart style/explode/
  allowReserved. OAS 3.1 applies multipart style without URI escaping. A part
  serialized by style carries its Content-Disposition. OAS ignores
  `contentType` for it, and [RFC7578 §4.4](https://www.rfc-editor.org/rfc/rfc7578#section-4.4)
  reads a part without a Content-Type as `text/plain`, which is what
  `describe_form_field` reports. A declared transfer coding also contributes its transfer header. A style serializes values, and OAS gives a file
  none, so bytes with a filename for such a member refuse with `InvalidSelection`.
- OAS 3.2 expands named array properties before applying encoding to each item,
  for both named form media. This differs from 3.1 `explode: false` on an array.
  Arrays of Parts with joining styles in pre-3.2 editions currently refuse;
  ordinary/exact scalar arrays support the declared joining styles.
- Text is UTF-8. Content-based URL forms use `+` for spaces; explicitly selected
  styles use `%20` and preserve structural separators independently of data. Multipart retains Unicode text
  and rejects control characters in names and filenames. A filename is sent as given, since
  [OAS Appendix C](https://spec.openapis.org/oas/v3.1.2.html#appendix-c-using-rfc6570-based-serialization)
  has users apply any escaping first: write `"` as `\"` and `\` as `\\`, or the
  filename refuses with `InvalidMetadata`. Filenames are never paths to open.
- Primitive default parts are text; object parts are JSON; binary/default octet
  parts accept finite bytes. OAS 3.0 binary/byte format affects default media;
  OpenAPI 3.1.0 and 3.1.1 use octet parts for binary strings. JSON
  parts preserve the exact supplied token spelling, including numeric exponents.
  A `null` alternative (`type: ["string", "null"]`, or 3.0 `nullable: true`)
  decides nothing for a value that is sent: the other declared types choose the
  default. A present OpenAPI 3.1 or 3.2 schema admitting every type selects octets. Where no declared type decides it (no property schema or
  types that disagree), the supplied value's JSON type is the only evidence and
  takes the table's row: an object is `application/json`; a string, number or
  boolean is `text/plain`; an array is one part per item, each by its own type,
  with a nested array as one JSON part; and a null is no part, as OAS 3.1.2 §4.8.15.1.1 allows for omitted nulls.
  Bytes have no JSON type and are `application/octet-stream`. An Encoding
  `contentType` always decides. `describe_form_field` reports no media for
  such a member, since it has no value to inspect.

Sources: [Swagger parameters](https://spec.openapis.org/oas/v2.0.html#parameter-object),
[3.0 encoding](https://spec.openapis.org/oas/v3.0.4.html#encoding-object),
[3.1 encoding](https://spec.openapis.org/oas/v3.1.2.html#encoding-object),
[3.2 encoding by name](https://spec.openapis.org/oas/v3.2.1.html#encoding-by-name).
The tuple percent-encoding spelling is the client's policy P11.

Schema evaluation is separate. The client reads only facts needed for an
unambiguous wire representation. A root `allOf` contributes all its member
declarations. A member's own `allOf` can supply compatible representation
facts. In OpenAPI 3.2, an `anyOf` or `oneOf` with an entry that gives no type declares no
type, content coding or item schema. When `anyOf` or `oneOf` declarations disagree, the client uses required
names, closed objects, member and item types, and simple literal values to
compare the supplied body with the branch combinations. A missing required
read-only property in OpenAPI 3.0 does not rule a combination out. Supplied
bytes have no JSON type and rule out a member schema only if it prohibits any
value. If the matching combinations agree on a wire form, the client uses it.
If they disagree, the located refusal lists the matching combinations and
their representations. If none match, it lists the original alternatives.

An empty collection emits no parts. A null media-branch member or item without explicit part metadata emits
no part. These rules also
apply to composed forms.

A root `not`, or `not` on a supplied member used to compare alternatives, can
prevent reading representation facts. So can `unevaluatedProperties` beside
`allOf` in OpenAPI 3.1 and later. A schema in `additionalProperties` can
contribute facts for an undeclared member and conflict with another
declaration. The client compares these facts without using `discriminator`.

The original schema and encoding values remain available. An inline field with explicit JSON media can retain an opaque
field schema while copying its exact JSON value. This does not resolve schema
references speculatively. Supported static references, anchors and compatible
type conjunctions supply declaration facts, including field membership, default
media and effective content coding. Unresolved relevant references produce typed
needs through [GRAPH.md](GRAPH.md); unsupported facts refuse, and only a part's
default media, where no declared type decides it, follows the supplied value
(above). `describe_form_field` uses the same
selected facts. Explicit JSON media cannot erase an unresolved relevant fact.
OAS schema `required` remains a hint; Swagger
`required` is a protocol requirement.

## Header and boundary policy

Multipart/form-data follows [RFC7578 §4.8](https://www.rfc-editor.org/rfc/rfc7578#section-4.8).
The library generates Content-Disposition and, for parts not serialized by
style, Content-Type. Omitted optional
custom declarations remain inspectable and do not block a request. Required
unsupported authored headers refuse precisely. Part inputs accept filename and
media metadata. Only an unnamed part takes header values, for headers its Encoding
Object declares; there is no route for others. References whose
unresolved target controls required
header behavior remain an explicit reference dependency. Content-transfer coding
support and an explicit interoperability policy remain open capabilities.

The library rejects caller-fixed boundaries, tries at most `boundary_attempts`
candidates of at most 70 bytes, and scans encoded headers and payloads for each
candidate before final allocation. This includes decoded text and exact JSON
material. Boundary spelling is private and may change. Count, collision scan and
write use the same bounded byte traversal. The body limit includes all delimiters,
headers, CRLF and percent expansion, not merely payload bytes.

## Resource ownership and refusal order

Defaults are 1024 emitted values or parts, 65536 metadata bytes, 500000 work
units and 16 boundary attempts. The part limit bounds generated part-header
lines. `body_bytes` caps the complete encoded output.
Configure these through document `Limits`; there is no order-dependent per-call
limits setter in this tranche.

Metadata has two independent phase ceilings. Admission charges field names once,
then filename/elected media for every supplied Part. Logical values use
ordinary/exact data admission rather than eager stringification.
Planning charges each emitted name, filename and effective media, including
repetition; generated fixed header syntax and delimiters use final body bytes.
These ceilings do not claim to be a total-process memory cap.

Work is independently capped during admission and preparation. Admission charges
fields and supplied Parts. An ordered set detects repeated names. Planning charges declaration comparisons, property/item/header/media
visits, stored joined pieces, boundary attempts and at-most-4096-byte chunks of
count/scan/write passes. Temporary media-list parsing is metadata-size bounded
before parser allocation. Joined key copies have aggregate body-byte admission.
Caller iterator, Into and arbitrary Serialize execution are outside these caps.

Name admission precedes duplicate matching, followed by value or part admission.
The first refusal stops iteration, drops drafts and ignores later setter work.
Set cancellation before setters to suppress ordinary serialization callbacks.
Preparation performs no user serialization and observes cancellation at encoding
checkpoints. Field errors carry bounded index/name/item context; source ranges
belong to their exact original owner (including normalized YAML traces).

Borrowed file bytes and metadata are copied during `form_fields`; shared file
owners remain shared. Ordinary values use a bounded generated exact owner;
exact inputs retain existing owners. Reusing models or fields repeats admission.
The plan retains Value handles and metadata, not fully encoded per-part buffers.
Final output is counted before allocation. Conversion from Vec to immutable Arc
can temporarily retain two wire-sized allocations; source owners, generated input,
plan structures, allocator overhead and RSS are separate measured resource domains.

## Remaining capabilities

Custom serialization conventions, schema branch/dynamic evaluation,
charsets other than UTF-8 and, for the text of a part, US-ASCII, multipart nested more than one level and streaming are explicit open
capabilities. A declaration/refusal is not positive support for them.
Finite raw input remains available now.

The finite representation choices, UTF-8 profile, field admission and boundaries
are client policies where standards do not determine them. Matrix row F01 in
[CAPABILITIES.md](CAPABILITIES.md) links edition authority and tests.
