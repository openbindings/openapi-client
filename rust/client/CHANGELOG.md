# Unreleased (0.0.0)

- **Changed request**, in OpenAPI 3.2: a form value or part has no content coding where only an entry
  of an ambiguous `anyOf` or `oneOf` names one. Such a keyword has an entry that gives the value no
  type (OAS 3.2.1 §4.24.4.2), as in
  `{"anyOf":[{"type":"string","contentEncoding":"base64"},{"maxLength":9}]}`. A part went out as
  encoded text with `Content-Transfer-Encoding: base64`. That field is gone, unless a header of the
  Encoding Object asks for it, and the media type alone decides: text goes out as it is, JSON as a
  JSON string, and under `application/octet-stream`, which is the default without any type, and
  other binary types the bytes that the Base64 stands for. In a URL-encoded form and a whole query
  only JSON differs, with its quotes. A string that is no Base64 is now refused where such bytes are
  asked for. Values are now sent that were refused because entries of such a keyword named different
  codings, or because of a coding that does not apply.

- **Changed request**, in OpenAPI 3.2: such an ambiguous keyword gives the items of an array no
  schema either (`items`, `prefixItems`). Each item is written as one that no schema describes, so by
  its own JSON type where no media type is declared: under
  `{"anyOf":[{"type":"array","items":{"type":"object"}},{"maxItems":3}]}` the string `"a"` goes out as
  text. It went out as JSON, and with `"items":{}` as the bytes of its Base64. This holds for an array
  given to a field, for the parts of a body and for parts nested in a part. Lists are now sent that
  were refused because of such item schemas, or for a `prefixItems` beside such a keyword.

- Send a string of OpenAPI 3.0 with `format: byte` whatever types its `anyOf` and `oneOf` name, as in
  `{"type":"string","format":"byte","anyOf":[{"type":"integer"}]}`. OpenAPI 3.0 reads neither for the
  media type of a part. Such a part without a declared media type was refused.

- Send a string with a content coding or, in OpenAPI 3.0, `format: byte` in a multipart part whose
  `text/*` type names `charset=us-ascii`. Its encoded text is US-ASCII. It was refused, and still is
  where the string has another character.

- Accept a JSON Schema `$id` that is the address or the `$self` of an OpenAPI document. A schema
  reference by that URI finds the schema, and every other reference the document. A fragment
  that the schema does not have names a schema of the document, as `#/components/schemas/Name` does.
  Such a document was refused as a whole. Two schemas with one `$id` still contradict each other.

- Send an array inside a Swagger 2.0 array, in a parameter or a `formData` field. Each array is
  joined by the `collectionFormat` at its own depth, so `[["a","b"],["c"]]` is `a%7Cb,c` under
  `csv` with `pipes` inside. Such a value was refused. It still is where an inner array of
  several items has the separator of an array around it.

- **Changed request:** a Swagger 2.0 `formData` array of arrays under `multi` was sent, with each
  inner array as JSON text. It now follows the inner `collectionFormat`: `[["a","b"]]` is `q=a%2Cb`
  and was `q=%5B%22a%22%2C%22b%22%5D`. In `multipart/form-data` the part is `text/plain` and was
  `application/json`. Now refused there: an empty inner array, `null` or an object inside an inner
  array, and an inner array of several items that has the separator of another array around it.

- Send an OpenAPI 3.2 whole query (`in: querystring`) of `text/plain`, `text/*` or `*/*` with
  `RequestBuilder::parameter`, percent-encoded once. An operation that declared a whole query
  under any type but JSON and a URL-encoded form was refused, also without a value for it.

- Add `RequestBuilder::serialized_parameter` for a `content` parameter whose bytes the caller has
  serialized, under any media type, and `RequestBuilder::encoded_querystring` for a whole query
  that is already percent-encoded.

- Send the braces of a Swagger 2.0 `basePath` as text of the path (`%7B`, `%7D`). It supports no
  templating. Such a path was refused.

- List every object in `Document::untyped_targets()`. The list ended at the `layout_roots` limit
  without saying so. `Document::layout_roots_left()` gives the number that a layout can add.

- Admit two OpenAPI 3.2 documents with the same `$self`, or one whose `$self` is the address of
  another. Only a reference by that URI from another document is refused (`IdentityCollision`). The
  second document was refused, and with it every operation. Two documents from one address are
  still refused.

- Read the root of an OpenAPI 3.2 document as the object a reference to the whole document
  expects, such as a Path Item, also through a `$self` with a fragment. It was refused as the
  wrong kind of object. A reference that expects a Callback Object still is.

- Accept userinfo in an OpenAPI 3.2 `$self` and in a JSON Schema `$id`, which an OpenAPI 3.1
  document can hold too. A reference by that URI finds the document or the schema, and a schema
  reference does so from a document of any edition, 3.0 included. One by a URI with userinfo that
  nothing known has is still refused, without asking for a resource. A document with such a
  `$self` was refused as a whole, and such a `$id` or reference where it was used. Error texts do
  not show the userinfo: `Diagnostic::display_with_location` writes "…" for that of a URI in a
  name or pointer.

- Send OpenAPI 3.2 multipart content by position. `RequestBuilder::multipart` takes the
  unnamed parts of a `multipart/*` body other than form data, and `form_items` a form-data
  body as an ordered list whose names may repeat. `prefixEncoding`, `itemEncoding`, the item
  schemas and `itemSchema` apply at each position. `Part::header` gives an unnamed part the
  value of a header its Encoding Object declares, and `FormReason::UndeclaredHeader` refuses
  another. `DiagnosticContext::Part` names the position of a refusal.

- Refuse an OpenAPI 3.2 unnamed part, and an item of an array given to a named field, whose schemas
  have no type in common (`FormReason::TypeIntersection`), also where the Encoding Object declares
  the media type and in nested content. The same holds for a schema with an unknown type name, such
  as `strng`, or another malformed `type` (`InvalidDeclaration`). A named field is refused so
  already. Such an item, and nested `multipart/mixed` content, was sent. A field with a style is not
  concerned.

- Take the item schemas of an array in a form only from the `anyOf` and `oneOf` entries that admit an
  array. One whose schema states them beside `anyOf` with `{"type":"null"}` was refused as conflicting.

  **Changed request**, in OpenAPI 3.0, 3.1 and 3.2: where one entry admits an array, the `items` of an
  entry that admits none no longer count. An entry admits none also where its own `allOf`, `anyOf` or
  `oneOf`, or the schema around it, rules out the array that it names. The default media type of the
  items can change for that reason. Their `contentEncoding` no longer counts either, also under a
  declared media type. An example is
  `{"anyOf":[{"type":"string","items":{"contentEncoding":"base64"}},{"type":"array"}]}` under
  `application/octet-stream`. `["YWI="]` was sent as Base64 text with `Content-Transfer-Encoding`, and
  is now sent as the two bytes it stands for. `["a"]`, which is no Base64, was sent and is refused.

- Refuse an OpenAPI 3.0 or 3.1 form value without a declared media type also when one of its schemas
  has a `contentEncoding` or, in 3.0, `format: byte`, and they have no type in common or name an
  unknown type, such as `{"type":"strng","contentEncoding":"base64"}`. It was sent as
  `application/octet-stream`.

- Lists reach `schema_fact_work` sooner, because the types are now read for each part or item: in
  OpenAPI 3.2 also under a declared media type, and in 3.0 and 3.1 also for items with a content
  coding. With the default limit, 1,000 items whose schema has 20 `allOf` entries were sent and are
  refused. 1,000 items of a plain or a nullable schema are still sent.

- Let a part or a URL-encoded field hold any nested form or multipart content that its media
  type and Encoding Object describe, one level deep. `Part::multipart`, `Part::form_fields`
  and `Part::form_items` give inner parts metadata of their own, with
  `FormField::owned_parts` for an array of them. Before, only a part under
  `multipart/mixed` with a concrete type at every position, or under a URL-encoded type with
  an `encoding`, was sent.

- **Changed request:** text with a character outside US-ASCII in a `text/plain` part of nested
  `multipart/mixed` content is now sent as `Content-Type: text/plain; charset=utf-8`. It was sent
  as `text/plain`, which RFC 2046 §4.1.2 reads as US-ASCII, so a receiver could lose those
  characters. US-ASCII text, and text whose declaration names `charset=utf-8`, is sent as before.
  This applies to OpenAPI 3.2 only. Requests of 3.0 and 3.1 do not change.

- Send a multipart part whose `text/*` type names `charset=us-ascii` as declared when its text is
  US-ASCII. It was refused. Text with another character is still refused.

- Send a form value whose `anyOf` or `oneOf` has an entry of another type than the schema around it,
  such as `{"type":"string","anyOf":[{"type":"string","format":"uuid"},{"type":"null"}]}`. It was
  refused in OpenAPI 3.0, 3.1 and 3.2 as soon as one combination of entries had no type in common,
  or held `false`. The types are now those of all the other combinations, and only a schema without
  any is refused. A field declared twice in one body is now read from both declarations where the
  client used only the first, so its media type can change, or the request can be refused.

- Send a form string of an OpenAPI 3.1.0 or 3.1.1 document whose schemas name several formats, such
  as `{"anyOf":[{"type":"string","format":"uuid"},{"type":"string","format":"email"}]}`. It was
  refused. In these versions only `format: binary` decides anything, and it does so wherever it
  stands among them. In OpenAPI 3.0 `byte` and `binary` select the same media type, so a field that
  one body declares with each is sent too. Beside another format they do not agree, and it is still
  refused.

  **Changed request**, in OpenAPI 3.1.0 and 3.1.1: `format: binary` now also counts in an entry that
  no value satisfies. The string `"YWI="` under
  `{"anyOf":[{"type":"array","format":"binary","oneOf":[false]},{"type":"string"}]}` was sent as
  `text/plain`, and is now sent as the `application/octet-stream` bytes it stands for. `"a"` was sent
  and is refused. A field that one body declares twice can be refused as ambiguous for the same reason.

- Send an OpenAPI 3.2 field with a `style`, `explode` or `allowReserved` in its Encoding Object
  whatever types its schemas declare. A style writes the value without reading them. It was refused
  when they had no type in common. The same holds for a styled part of a 3.1
  `multipart/form-data` body whose field is declared more than once: only its `contentEncoding`
  must then be the same everywhere.

- Read named fields as an object whatever schema a `multipart/form-data` body has. `itemSchema`,
  `prefixEncoding` and `itemEncoding` refused them unless the schema described an object. OAS 3.2
  §4.14.5.2 has `prefixEncoding` and `itemEncoding` entries without a corresponding item ignored.
  That `itemSchema` and an array `schema` say nothing of named fields is this client's reading:
  the schema chooses between object and array only when a body is read, and the client does not
  check values against schemas. A media type that only a position declares applies in
  `form_items`.

- Read Swagger 2.0 declarations that say nothing about the request, or that only part of it
  depends on, without refusing the operation:
  - `responses` that is empty or declares no response, such as one that holds only `2XX`.
  - An entry of `consumes` or `produces` that is no media type. It governs nothing, and an entry
    listed twice counts once. For a sole such entry of `consumes`, `media()` gives the body or form
    its type, as for a malformed `content` key.
  - An optional parameter without a known `type`. Only a value supplied for it is refused.
  - An API key in a place other than a query or a header. Only its security alternative is refused.
  - `schemes` in capitals, such as `HTTPS`.

- Use every login that a description declares well enough for a request. `describe()`
  failed for each operation that names one of these schemes:
  - An `oauth2` scheme whose sign-in flow cannot be read, in every edition: one without `scopes`
    or a required URL, or of an unknown name. The same holds for an `openIdConnect` scheme without
    a readable `openIdConnectUrl`. Both only say how to obtain a token, so a supplied token is
    now sent. Without one the request is still refused, with `MissingCredential`.
  - A scheme that lacks what a request needs: a `type`, the `name` or a usable `in` of an
    `apiKey`, or the `scheme` of an `http` scheme. It disables only the alternatives that name
    it. Preparing a request that elects one is refused as before, at the same place.
  - A scheme whose `$ref` leads nowhere, in a circle or to something else, likewise. A `$ref`
    into a document that was not supplied still fails with `ResourceUnavailable`.
  - A `bearerFormat` that is no string is no hint, and refuses nothing.

  **Code that reads `SecurityScheme` has to change:**
  - **`OAuth2 { flows }` needs the new field `unreadable`, or `..`.** It holds a diagnostic at the
    place of each flow that is missing from `flows`.
  - **`url` of `OpenIdConnect` is a `Result<String, Diagnostic>` instead of a `String`.** Take the
    URL from `Ok`. `Err` holds the place of a scheme without one, which still takes a token.
  - **`Malformed { error }` is new.** A match with a wildcard arm compiles unchanged, and that arm
    now meets such schemes. An alternative that names one cannot be used.

- Fill a required Swagger 2.0 header parameter named `Content-Type` from the media type of the
  content. The request was refused with `MissingInput`. A value beside content stays refused, with
  `InvalidHeader`, so no request has two such fields. Without content the caller's value is
  needed, and sent as given.

- Read a plain `swagger: 2.0` in YAML as the edition `"2.0"` it names, also through an alias. It
  was a number, and the document was refused. A JSON number and a tagged one still are.

- Fill a required parameter that shares its field with a security scheme only from a credential
  of the elected alternative, in every edition. A credential held for another alternative was
  sent. Where the elected alternative has no scheme with the field, only the caller's value fills
  the parameter, and the request is refused with `MissingInput` without one. With several
  alternatives and none elected, the refusal stays `AmbiguousSelection`.

- Send one `Authorization` field when a Swagger 2.0 operation declares a header parameter of that
  name beside a `basic` or `oauth2` login. A supplied value takes the credential's place, and the
  credential fills the parameter otherwise, as for an API key. `Parameter::api_keys` lists the
  scheme. The request was refused.

- Refuse a Swagger 2.0 `null` or `[]` supplied for a parameter that shares its field with a login.
  The held credential was sent in its place. OpenAPI 3.x still leaves such a value out.

- Ignore a `$ref` in an Operation Object, where no edition defines one, as any other field
  OpenAPI does not define. It refused the operation. `describe()` and
  `PreparedRequest::ignored_reference()` report it, and what it points to is not read.

- Give a failure before anything was sent, such as a refused connection, a code of its own:
  `NotSent`, no longer `TransportFailure`. A host says so with `UploadState::NotStarted` and no
  response. A request that follows a redirect keeps `TransportFailure`. The native companion now does for each failed connection, where it said `Unknown`.

- Bound a response body read as it arrives, of which only a prefix is kept, by the new
  `Limits::stream_bytes` in place of `Limits::body_bytes`. It has no total by default. A host
  reads the bound from `ResponseAdmission::stream_bytes()` and marks a body it stopped there
  with `ResponseInput::stream`; the reason is the limit `StreamBytes`.

- Read an empty `responses` object in an OpenAPI 3.0 operation as an absent one,
  as common 3.0 tools do. The operation was refused, though the object says
  nothing about its request. Later editions still refuse one.

- Send a `multipart/form-data` part without the headers its Encoding Object declares,
  other than `Content-Type` and a settled `Content-Transfer-Encoding`, as RFC 7578
  §4.8 says. A required one refused the body, and a reference to one had to resolve.
  `FormReason::UnsupportedHeader` is gone.

- Read an OpenAPI 3.2 `itemSchema` only under a sequential media type, whose items it
  describes, and none of `itemSchema`, `prefixEncoding` and `itemEncoding` for a JSON or
  URL-encoded body, nor for named fields. They refused every JSON and multipart body, and an
  `itemSchema` a URL-encoded one.

- Refuse a primitive or an array under `deepObject` in OpenAPI 3.2, whose style table admits only
  an object (§4.12.3). A declared top-level array there no longer asks for an array format.

- Send a part's filename as given. Before, a `"` or `\` in it gained a `\`, which
  changed a name that was escaped already, as OpenAPI expects. A filename with a
  `"` or `\` that is not escaped now refuses with `InvalidMetadata`.

- Do not count an API key that a literal query pair of the Paths key writes as a
  credential. The description publishes that value. `credential_schemes` no
  longer lists its scheme, and a redirect that repeats the pair at another origin
  is no longer refused. A key the caller supplies, also through a template
  expression in the Paths key, still keeps to its origins. A TRACE request with
  such a key in the Paths key is refused, as one with any other key is.

- End an upload with its call in the native companion. Cancellation, a deadline,
  a dropped call and an early refusal no longer leave the rest of a body over
  128 KiB to the connection, even when the peer has stopped reading. After any
  other early response the call now lasts until the upload is delivered or the
  deadline passes. `Outcome::upload()` is `Incomplete` when the connection never
  took the last byte.

- Allow explicit OpenAPI 3.2 event-stream Accept selection from concrete
  inline or referenced declarations. Keep automatic headers unchanged.

- Add `Operation::describe_for_negotiation` for callers that need resolved
  response keys. In 3.2 it leaves response media references unresolved.

- Let the Rust reqwest companion offer response bytes to a caller as they
  arrive, including a single gzip coding. Keep diagnostic prefixes separate
  from complete bodies. Distinguish wire and decoded byte limits.

- Count repeated Swagger query names and values before building the pairs.
  Check cancellation during encoding. Preserve query order, duplicates and
  the original spelling of numbers.

- Send a JSON whole query and write a nested URL form or positional mixed
  part within a named OpenAPI 3.2 multipart request. Borrow staged nested
  field names until their emitted metadata is checked.
- Include complete JSON sequence media in generated Accept headers.

- Read the explicit OpenAPI 3.2 schema dialect dated 2025-09-17. The default
  remains 2026-02-26. Indexing these previously opaque schemas makes their
  references and form facts available. Duplicate anchors can now prevent a
  description from loading, including in unused components.

- Compress JSON, forms and `RequestBuilder::serialized_body` content when a
  declared `Content-Encoding` parameter is `gzip`. Before, the header was sent with
  content that was not compressed. `identity` changes nothing, and another value
  refuses with `UnsupportedContentCoding`. The compressed content has the
  `Limits::body_bytes` limit. `raw_body` content is sent as it is.
- Accept a header parameter or header API key named `Cookie`. Its value goes first
  in the one `Cookie` field, which is marked sensitive, and cookie pairs follow.
  Before, the parameter was refused, and a `Cookie` field beside cookie pairs
  returned `CredentialCollision`.
- Read a parameter's `content` key `*/*` or `text/*` as `text/plain`. Before, the
  operation refused with `InvalidDeclaration`. Other ranges still do.

- Form fields retain their part metadata through admission and serialization. Field, part and writer limits use the same counters across those stages.
- Stream a URL-encoded form component with the same escaping rules as request preparation using `form::UrlEncoding`.
- Read a media type or range with `inspect::MediaType`, and write it in one
  spelling.
- List the objects that local references name outside the standard protocol
  positions, with the kind each reference gives, so a caller can add the layout
  they need.
- Choose brackets, indices, repeat or comma for a nested query parameter or
  named form field. Inspect the declared shapes before offering a choice.
  OpenAPI 3.2 whole-query forms accept the same field values and choices.
- Use the exact Paths key for lookup, send its literal query pairs first and
  omit its fragment. Inspection identifies parameters that a literal pair supplies.
- Inspect malformed content keys and complete a sole malformed request key
  with an explicit media type. Requests negotiate the declared response ranges.
- Send declared multipart transfer codings and select a URL-encoded field's
  representation from its Encoding Object's list or range.
- Supply one credential for security schemes that use the same credential
  form and field. Conflicting values identify both scheme names.

- Supply a declared API key as a parameter, as a credential for the destination,
  or as a literal query pair. Inspect matching scheme names on the parameter.
  Preparation uses its declared serialization and records the origin of a supplied
  key for redirects.
- Elect request media according to the supplied body. Finished bytes support
  OpenAPI 3.2 sequential media. An explicit Accept keeps its place.
- Preserve repeated query and form names in 3.0 and 3.1. Refuse a partial query
  expression or a path substitution selecting a fixed sibling for the same method.
  Inspect literal query names in one pass. Multipart identity coding accepts bytes.

- Send named multipart and URL-encoded fields declared through root `allOf`,
  `anyOf` and `oneOf`, and read compatible representation facts through a
  member's own `allOf`. Use an agreed wire form among matching combinations.
  A located refusal identifies the branch pointers and their wire forms when
  the supplied body cannot distinguish them.

- Include ignored OpenAPI 3.x header declarations named Accept, Content-Type or
  Authorization in `Operation::parameters()`. Check
  `Parameter::unsupported_reason()` before offering or supplying a value.
  Supplying a value for one returns `IgnoredHeaderParameter`.

- Preserve JSON syntax reasons, locate raw control characters at the offending
  byte and point unexpected ends of JSON input at the end of the text.

- Point YAML indentation and block sequence separator diagnostics at the
  offending tab byte.

- Add native `SendProgress`, `Client::send_tracked` and `advanced::execute_tracked`.
  After a caller's deadline drops the future, `may_have_been_sent()` distinguishes
  an unsent request from a possible send, including across explicit redirect steps.
  A queued request can still be discarded before a write. Read the handle
  for this distinction even when the outcome reports an unknown upload.

- Require Serde 1.0.230. Serde, serde_core and serde_derive 1.0.229 were
  yanked; the lock now resolves 1.0.230.

- Name an unexpected YAML character by its Unicode code point and identify
  C1 controls. The diagnostic highlights the character, including when the
  parser reports the start of its plain scalar.

- Report `the connection closed before the whole body arrived` in the native
  client's `Outcome::host_error_detail()` when the response body ends early.
  Previously this reported `response body delivery failed`.

- List optional OpenAPI 3.x parameters that declare neither `schema` nor
  `content` and allow requests that omit them. Previously they blocked the
  operation with `InvalidDeclaration`. Supplying a value now returns
  `UnsupportedParameter` with `MissingParameterValueDescription`.
  `Parameter::unsupported_reason()` exposes the reason before preparation.

- Add `ClientBuilder::decode_gzip(true)` to the native companion. It advertises
  gzip when the caller supplies no Accept-Encoding and decodes gzip and x-gzip
  within the response body limit. The default still delivers wire bytes.

- Identify a connection that closed before the native client received a
  response in `Outcome::host_error_detail()`. Keep `request dispatch failed`
  when hyper canceled the request before sending it.

- Preserve a literal `$serde_json::private::RawValue` member in exact JSON
  values, including constructed values and response bodies. With serde_json
  1.0.157, an object beginning with that member could return `InvalidJson`
  and cause the description loader to retry as YAML.

- Require `serde_json` 1.0.157 or later in the 1.x line for RUSTSEC-2026-0649
  and RUSTSEC-2026-0650.

- Ignore undefined Responses Object keys such as `404.0`. Operation
  descriptions list those names in `ignored_response_keys` and requests can
  use the declared responses.

- Refuse a `multipart/form-data` body that yields no parts with
  `FormReason::EmptyMultipart`. RFC 2046 §5.1.1 requires at least one part.

- Identify empty description input and under-indented continuations in quoted
  YAML scalars. Other YAML syntax failures include the parser's cause when
  available, with input values omitted.

- Describe authored scope lists for all security schemes in Swagger 2.0 and
  OpenAPI 3.0. A non-empty list on a non-OAuth scheme no longer prevents
  describing the operation or preparing a request with that alternative.

- Explain a YAML syntax failure caused by a tab in indentation with
  `YamlReason::TabIndentation`. The code stays `Code::InvalidYaml`.

- Say that the response body exceeds the byte limit when a read reaches
  `Limits::body_bytes` and more bytes followed, regardless of media type.

- Distinguish DNS resolution failure, connection refusal and TLS establishment
  failure in the native client's `Outcome::host_error_detail()`.

- Resolve a relative JSON Schema `$id` such as `tile.json` and a `$ref` to it
  in the same anonymous source. Previously these reported `MissingResourceBase`.
  A reference to a missing private identifier now reports `MissingReference` at
  the reference without requesting bytes. The resource and schema URI getters
  expose only public URIs.

- Match a concrete request media type such as `application/vnd.example+json`
  against a structured-suffix range such as `application/*+json`, ignoring
  ASCII case. The match requires the same top-level type and a subtype ending
  in `+suffix`. An exact subtype takes precedence, followed by `type/*+suffix`,
  `type/*` and `*/*`. Within each rank, more matching parameters take precedence
  and ties still refuse.

- Send `Content-Length: 0` when the native client sends an empty request body
  or sends a POST, PUT or PATCH without a body, as recommended by RFC 9110 §8.6.

- Resolve the exact host `localhost` to `127.0.0.1` and `::1` in the native
  client. A system resolver or hosts file could previously send a direct
  request for `localhost` to another machine.

- Accept a valid OpenAPI 3.2 Response Object without `description`. OAS 3.2.1
  §4.17.1 no longer marks it REQUIRED, but the client required it in every
  edition, so such a response blocked `describe()` and preparation of its whole
  operation. Earlier
  editions still require it (OAS 3.1.2 §4.8.17.1). A declaration authored in
  place with the wrong shape or a missing required field is now
  `InvalidDeclaration`; `WrongReferenceKind` is kept for a reference whose target
  is the wrong kind.

- Leave out a style-based parameter value that is null, an empty array or an
  empty object. RFC 6570 §2.3 calls these values undefined, and an expansion
  leaves an undefined variable out (§3.2.1), as OAS 3.1.2 Appendix C.4.3 shows
  for an empty object. An optional parameter is now omitted, and a required one refuses with
  `MissingInput`. Null refused with `UnsupportedValue`, and an empty collection
  with `UnsupportedParameter` and `UnsupportedStyleCombination`, which describes
  an unsupported style and explode combination, though the combination is
  supported. An empty string is still sent and a collection that holds null
  still refuses. A content parameter keeps its own rule, so JSON `null`, `[]`
  and `{}` are sent as representations, and Swagger 2.0 parameters are
  unchanged.

- Refuse a `form` cookie value that is not cookie-octets (RFC 6265 §4.1.1).
  Under 3.0 and 3.1, `form` without explosion joins an array's members, or an
  object's names and values, with commas, which a cookie value cannot carry, so
  a server would split or misread the value (OAS 3.1.2 Appendix D.1 calls
  `form` with several values always incorrect for a cookie). Preparation now
  refuses with `InvalidHeader`, located at the value. A comma inside data was
  already percent-encoded, and 3.2 already refused the combination at the
  declaration. Header values stay unchanged in every edition, 3.0 included:
  OAS 3.1.2 forbids percent-encoding them (§4.8.12.2.2), and its Appendix D.1
  records that percent-encoding was never intended to apply to headers, though
  OAS 3.0.4 still describes it for a `schema` header. A header value must still
  be a valid field value (RFC 9110 §5.5).

- Refuse a redirect step whose `Location` repeats a query API key for an origin
  outside the key's grant. The derived request would have sent the key there,
  past the origins its caller allowed. The step now derives nothing and
  refuses with `CredentialOrigin`, naming the scheme in a `Credential` context;
  the 3xx stays the final outcome and can still be inspected. A grant that
  names the other origin lets the key follow.

- Refuse a TRACE request that carries a credential, a cookie or a field marked
  sensitive. RFC 9110 §9.3.8 says a client must not send such fields in TRACE,
  since the response echoes them. Electing a security alternative that applies
  a credential refuses with `InvalidSelection` and the reason
  `Selection(Security)`; a `Cookie`, `Authorization` or `Proxy-Authorization`
  field, or a sensitive field, refuses with `InvalidHeader`. An anonymous
  alternative is still sent.

- Add `RequestBuilder::default_server` and `RequestBuilder::default_base_url`,
  which elect a server or base URL only when the request makes no `server` or
  `base_url` election of its own, so a transport configured once can supply a
  default that each call can still override. A default index applies to each
  operation's effective servers and refuses with `InvalidSelection` where an
  operation does not have it; origin checks use the server it selects. The
  native companion adds `ClientBuilder::server` and `ClientBuilder::base_url`,
  which apply them. Several usable servers without an election still refuse
  with `AmbiguousSelection`.

- Report a supplied credential that cannot be sent as `InvalidCredential`, not
  `MissingCredential`, with the reason `Credential(CredentialReason::Malformed)`
  (a bearer token outside RFC 6750 `b64token`, or a Basic user-id with `:` or a
  control character) or `Credential(CredentialReason::WrongKind)` (for example
  an API key for a bearer scheme), and the scheme in a `Credential` context.
  `MissingCredential` is kept for a scheme with no supplied credential.

- Remove `Proxy-Authorization` on a cross-origin redirect, like `Authorization`:
  its value consists of credentials (RFC 9110 §11.7.2). Add
  `RequestBuilder::sensitive_parameter` for a secret in a declared parameter,
  such as an `X-Auth-Token` header: its field is sensitive, as
  `Header::sensitive` makes one, so the redirect step removes it on another
  origin. A query or path value is part of the target and refuses the mark with
  `UnsupportedParameter`.

- Refuse content in a TRACE request, which a client must not send (RFC 9110
  §9.3.8). In 3.1 and 3.2, supplied content refuses with `InvalidSelection`, and
  a request body declared required on TRACE is `InvalidDeclaration`, since it
  cannot be met; 3.0 already ignores `requestBody` on TRACE.

- Compare decoded names when a query API key is checked against the query
  parameters. A content parameter's name is form-urlencoded and a style
  parameter's keeps its RFC 3986 spelling, so a parameter and a key with the
  same name could both be sent; preparation now refuses with
  `CredentialCollision`.

- Add `Outcome::received_2xx`, which accepts a received 2xx response in the order
  the JSON reads use and returns its status without reading the body, and
  `Outcome::header`, the first retained field with a name, compared
  case-insensitively.

- `Diagnostic` no longer returns a copy of itself from `Error::source`, so an
  error chain prints each refusal once. The copy was kept for parse and request
  wrappers that were never published.

- Describe an operation whose security alternative names a scheme the
  document does not declare. OAS 3.1.2 §4.8.30 requires each name to
  correspond to a declared scheme, which makes that alternative unusable, but
  `describe()` refused the whole operation, hiding its usable alternatives.
  `SecurityAlternative` gains `undefined_schemes`, the undefined names in
  authored order; `requirements` lists the alternative's declared schemes, and
  an alternative with either list non-empty is not anonymous. Preparing a
  request that elects such an alternative still refuses with
  `UndefinedSecurityScheme`, and other alternatives prepare as before. In
  OpenAPI 3.2 such a name is a URI reference, resolved as before. Code that
  builds a `SecurityAlternative` with a struct literal must add the field.

- Report a missed connect deadline in the native companion as the connection
  failure it is. The companion tested for a timeout before a connection
  failure, so a connection or TLS handshake that outlived the connect deadline
  had the detail `request deadline exceeded`, which reads as if the request may
  have been sent. Nothing is written before the connection is established, and
  it now has the detail `connection or TLS establishment failed`, like any other
  connection failure. The total deadline keeps its detail.

- Name the bound when a JSON read refuses a body cut off at
  `Limits::body_bytes`. The `IncompleteBody` refusal now has the reason
  `Limit` of kind `BodyBytes`, with the bound as `maximum`, whether the host or
  the core cut the body off; before, it could not be told from a failed body.
  The code is unchanged, and truncation still sets no `Outcome::error()`.

- Add `graph::YamlKeys` and `ResourceInput::yaml_keys`, and read YAML mapping
  keys as their text by default, in `Document::parse` and the document builder.
  OAS 3.0.4 and 3.1.2 §4.2 limit keys to scalar strings as the YAML Failsafe
  schema defines them, and that schema reads every plain scalar as a string, so
  a hand-written `200:` response key is the member `"200"` rather than a
  refusal, and `0x1F` stays `"0x1F"` rather than becoming 31. OAS 3.2.1 §3.1
  points to RFC 9512 §3.4, which lists keys that are not strings as an
  interoperability risk, so the reading holds there too. Composite keys and tags
  outside the JSON-compatible set still refuse, values keep their Core-schema
  resolution, and keys that read alike, such as `200` and `'200'`, are one key
  repeated. `YamlKeys::Strings` opts into refusing keys that do not resolve to
  strings under the Core schema. JSON is unaffected.

- Resolve and serialize a redirect's `Location` using the URL Standard. Native
  and Fetch can now send the next request when `Location` contains a query
  apostrophe, an encoded dot segment, IPv4 shorthand, an uncompressed IPv6
  address or a percent-encoded host. For example, `/a/%2e%2e/b?q='` becomes
  `/b?q=%27`, and `https://CDN.example:443` becomes `https://cdn.example/`.
  The step omits the fragment, keeps the resolved query pairs and checks
  credentials against the origin of the target it will send.

- Add `PreparedRequest::credential_schemes`, the names of the security schemes
  whose credentials a prepared request carries, in ascending order. A host
  could tell header credentials by their sensitive mark, but not a query API
  key, which is only in the target, nor which scheme a `Cookie` pair or an
  `Authorization` field belongs to. The list holds the elected alternative's
  schemes, wherever preparation placed each credential, and is empty for an
  anonymous request; a supplied credential the alternative does not use is not
  applied and not listed. On a request derived by `follow_redirect` it lists
  only the credentials still carried: header and cookie credentials while their
  fields remain, and a query key while a pair of the new target's query
  percent-decodes to its name and value.

- Add `ClientBuilder::user_agent` to the native companion. The `User-Agent` is
  sent only on requests whose prepared fields carry none, so a declared header
  parameter or an explicit header wins, and it also identifies the client on a
  CONNECT request to a proxy. A value that is not an HTTP field value (RFC 9110
  §5.5) makes `build` refuse with `InvalidHeader`. By default no User-Agent is
  sent, as before.

- Add `ClientBuilder::proxy` to the native companion, taking `proxy::Proxy`,
  a re-export of `reqwest::Proxy` (as `tls::Certificate` re-exports reqwest's
  certificate), so a host can route requests, per destination with
  `Proxy::custom`. The client still reads no proxy from the environment or
  system settings and connects directly by default. Through a proxy, redirects
  stay unfollowed and no request is repeated after it may have been sent; a
  proxy's `407` to a plain request is that request's response, and a `407` to
  CONNECT fails the connection without a response. The forward proxy for
  `http` and the CONNECT tunnel for `https` are qualified over loopback;
  `rust/qualification/connection-reuse.md` lists what is not.

- Choose a form member's default media by the supplied value's JSON type when
  no declared type decides it: no property schema, no `type`, or types that
  disagree such as `["string", "object"]`. OAS bases the default on the
  property's type (3.0.4 Encoding Object, 3.1.2 §4.8.15.1.1), and the value is
  then the only evidence: an object is `application/json`, a string, number or
  boolean `text/plain`, an array one part per item by the item's type (a
  nested array is one JSON part), and a null no part. Such values used to
  refuse with `UnsupportedMedia` or `UnsupportedSchema`. Bytes take
  `application/octet-stream`, as they did with no type, and a declared
  `contentType` or a schema whose types agree decides as before.
  `describe_form_field` reports an empty `media_types` for such a member.

- Refuse bytes with a filename for a multipart member whose Encoding Object sets
  `style`, `explode` or `allowReserved` (OAS 3.1 and 3.2), with
  `InvalidSelection`. A style serializes values and OAS gives a file no style
  serialization; the part was sent with its filename and no `Content-Type`, so
  a receiver read the file as `text/plain`. Bytes without a filename are still
  the member's text.

- Write a host's percent-encoded octets in uppercase hexadecimal when deriving
  a credential origin, the normal form RFC 3986 §6.2.2.1 gives them. They were
  lowercased with the rest of the host.

- Stop refusing an exploded object cookie parameter (`form`, `explode: true`)
  whose own name is not a cookie token. Such a parameter writes only its
  members' names, and each of those must still be a token (RFC 6265 §4.1.1).

- Stop treating a Path Item `$ref` whose referring and referenced items both
  carry `summary` or `description` as a conflict. Neither field changes a
  request, so the path's operations stay discoverable and preparable, and
  `ResolvedReference` reports the referring item's text. Repeated `parameters`,
  `servers` and methods conflict as before.

- Ignore an OAS 3.0 `requestBody` on OPTIONS as on GET, HEAD, DELETE and TRACE.
  OAS 3.0.4 §4.7.10.1 supports `requestBody` only where HTTP explicitly defines
  request body semantics and has consumers ignore it elsewhere; RFC 7231 §4.3.7
  defines no use for an OPTIONS payload. A 3.0 OPTIONS operation that marks its
  body required no longer refuses with `MissingBody`, and supplying a body for it
  refuses with `InvalidSelection`. OAS 3.1 and 3.2 are unchanged.

- Keep a GET's method, content and content fields when the redirect step follows
  a 303. The Fetch standard changes the method and drops the body on a 303 only
  when the method is neither GET nor HEAD.

- Send a multipart part that is serialized by style (its Encoding Object sets
  `style`, `explode` or `allowReserved`, OAS 3.1 and 3.2) without a
  `Content-Type`, where it used to carry `Content-Type: text/plain`. OAS ignores
  `contentType` for such a part and places only its name and value (3.1.2
  §4.8.15.1.2, Appendix C); RFC 7578 §4.4 reads the absent header as
  `text/plain`, and it is the form browsers and common HTTP clients write for a
  text field. Parts with a declared or default content type are unchanged.

- Choose a form member's default media from its non-null types when its schema
  also allows `null` (`type: ["string", "null"]`, or OAS 3.0 `nullable: true`),
  instead of refusing with `UnsupportedSchema`. OAS 3.1.2 §4.8.15.1.1 makes the
  null alternative irrelevant to a value that is sent. Non-null types that
  disagree, and a schema that allows only `null`, still refuse.

- Support `content` cookie parameters, which OAS recommends for a cookie whose
  value percent-encoding does not suit (§4.8.12.2.3, Appendix D.1). The
  representation is sent unchanged and must be a cookie-value (RFC 6265
  §4.1.1); otherwise the request refuses with `InvalidHeader`.

- Send cookie names unchanged, and cookie API key values too, since a server
  reads both as they are (RFC 6265 §4.1.1). Names that are not tokens and key
  values that are not cookie-values now refuse with `InvalidHeader` instead of
  being percent-encoded into another cookie. `form` cookie values stay
  percent-encoded, as RFC 6570 defines them.

- Move effective server choices out of `describe()` into `Operation::servers()`
  and `servers_with_cancellation()`. Operations usually inherit one server list,
  so describing every operation rebuilt the same descriptions each time; a
  caller can now build each distinct list once, identifying it for OpenAPI 3.x
  by `inspect().servers`. A malformed server list no longer stops `describe()`.
  Unpublished breaking change: `EffectiveOperationDescription` has no `servers`
  field; call `servers()` instead.

- Add `RequestBuilder::base_url`, which replaces an operation's effective
  servers with one absolute http or https URL without userinfo, query or
  fragment, such as a staging deployment. The request target, credential
  origins and the redirect step's origin checks use it; `server` and
  `server_variable` refuse alongside it. Add `SelectionKind::BaseUrl` for its
  diagnostics; exhaustive matches need an added arm.

- Apply the schemes of a security alternative in ascending order of scheme name,
  so two query or two cookie API keys are written in that order rather than in
  the requirement object's member order. Parameters keep their effective order:
  Path Item parameters with overrides in place, then the Operation's own. The
  order is recorded as client policy CP26 in `docs/policies.md`.

- Treat a media type whose subtype ends in `+json` as JSON under any top-level
  type, such as `model/gltf+json` (RFC 6839 §3.1), for request bodies, content
  parameters and response reads. Only `application/` subtypes counted before.
  A request body that declares `application/json` beside such a type, for
  example `model/gltf+json`, now has two media compatible with a JSON body, so
  automatic election refuses with `AmbiguousSelection` where it used to choose
  `application/json`; name the media with `media(..)`.

- Declare dependencies as caret ranges at their previous minimums instead of
  exact versions, so a consumer can resolve one compatible tokio, serde_json,
  http, bytes or wasm-bindgen with its other dependencies (for example a crate
  requiring tokio 1.54.1). `Cargo.lock` still records the qualified versions.
  The native companion keeps exact reqwest 0.13.5, hyper 1.12.0 and hyper-util
  0.1.21, which its no-replay audit covers. See "Dependency requirements" in
  the Rust README.

- Add `PreparedRequest::follow_redirect`, an explicit redirect step that derives
  the next request from a 301, 302, 303, 307 or 308 outcome and sends nothing.
  It applies the Fetch standard's method and content rules and targets the
  resolved `Location`, adding and removing no query pair, so a query credential
  follows only when the `Location` carries it. It keeps header and cookie
  credentials on the same origin and removes them and `Cookie` on another, refuses https to http,
  requires complete header delivery and refuses an opaque redirect. Add `Limits::redirects`
  (default 20), `LimitKind::Redirects`, `DiagnosticReason::Redirect` and
  `diagnostics::RedirectRefusal`. Struct literals of `Limits` without
  `..Limits::default()` need the new field. Admission, `send` and existing
  outcomes are unchanged.

- Merge Response into immutable Outcome with optional received-fact accessors.
  Replace composite JSON policy records/functions with borrowed `received_2xx_json`,
  `received_2xx_json_exact` and `body_json` reads sharing one lazy decode cache.
  Actual execution diagnostics precede cancellation; HttpStatus is explicit.
  Unspecified headers and uncertain upload remain admissible. The former strict
  upload policy survives only as a private qualification application example.

- Add an optional unpublished Rust Fetch companion with Browser/Worker profiles,
  explicit host-managed replay, exact Request preflight, bounded incremental
  response collection and local future cleanup. Every body uses HostDelivered;
  host qualification and resource gates remain separate from author checks.

- Add Provenance::HostDelivered for exact host-exposed body interpretation, without
  a wire-equality or decompression assertion. The existing JSON API parses those
  bytes while retaining Content-Encoding as metadata; all other guards remain.
  Exhaustive matches need an added arm. Wire/Decoded/Unknown and native stay unchanged.

- Add immutable response admission views and HeaderDelivery evidence. DispatchRequest
  is now produced by invocation; migrate response_limit to response_admission().
- Truthful adapter metadata cutoffs and core omissions preserve raw responses and
  refuse JSON with IncompleteHeaders, without inventing transport failure. Retained
  malformed evidence and contradictory ExactFields/Incomplete remain invalid.
- Bound native response metadata before copying names/values; retain strict replay,
  upload, pooling and body provenance behavior. See HOSTS.md.

- Value-located diagnostics retain source bytes through an owning source_position()
  accessor. Same-resource YAML reference errors now use authored related ranges.
- OAS 3.0 private type facts account for a local nullable declaration and retain
  its contribution without treating declaration facts as instance validation.
- Private schema facts retain only payload contributors for Known provenance;
  absence checks still run and remain evidence when the complete fact is Absent.
- Identity-collision diagnostics retain the earlier claimant as an owning
  SourcePosition in their typed reason. Authored JSON/YAML remains available
  after document handles are dropped; the later primary site is unchanged.
- Add explicit host replay admission/invocation policy with strict defaults and
  private outcome assurance. Add controlled HostRefusal diagnostic conversion.
- Make ResponseInput non-exhaustive with an Unknown-fidelity constructor; retain
  delivered structured-field fidelity independently from core omission and body
  provenance. Native and Fetch-derived metadata declare HostProcessed.
- Redact arbitrary header names in Header and HostCapabilities Debug. See HOSTS.md.

- Add immutable schema identity, dialect and anchor indexing, owning inspection
  handles, one-edge static resolution and uniform missing-resource/layout recovery.
  Add private bounded declaration facts without wiring them into request encoding.
- Unpublished breaking migration: ResourceNeed URI, protocol-kind, edition and
  target-pointer getters now return Option; new typed interpretation/fragment
  getters distinguish schema needs and anonymous layout repair. See SCHEMAS.md.
- Extend the shared logical encoder with label/matrix path and space/pipe-delimited
  query and eligible form values. Keep structural delimiters separate from data,
  refuse ambiguous active delimiters at caller values, and preserve edition rules.
- Prepare single-media JSON/text content parameters through existing parameter
  inputs, preserving exact JSON tokens without evaluating payload schemas. Actual
  Media Type references use the existing corrective resource path. Query content
  uses the content form-encoding profile; path/header framing remains protected.
  See SERIALIZATION.md and the structured_parameters example.

- Reduce finite form planning memory for expanded scalar fields by reserving one
  piece initially while retaining bounded geometric growth for joined values.

- Locate unsupported deepObject caller shapes and ambiguous member names at the
  supplied value, preserving exact or generated input ownership. Refuse explicit
  `explode: false` for OpenAPI 3.2 schema-based cookie parameters using `form` or
  `cookie` style before preparation; retain older-edition behavior and valid
  exploded form cookies.

- Share private logical serialization atoms across parameters and forms. Add flat
  `deepObject`, component-safe reserved expansion, final-name credential collision
  checks, bounded parameter output planning and corrective style diagnostics.
- Canonicalize style spaces as `%20` while retaining `+` for content URL forms;
  preserve structural commas separately from data. Keep 3.0 multipart ignoring
  style fields and 3.2 outer-array item expansion. See SERIALIZATION.md.

- Add immutable caller-supplied resource graphs, typed protocol sites, external
  Path Item discovery and uniform corrective resource/layout needs. New snapshots
  share original source arenas and reject stale sites/needs. See GRAPH.md.
- Separate aggregate descriptor work from reference-chain depth. Preserve exact
  source chains, entry-root implicit names, 3.2 security URI precedence and `$self`
  identity independently from server retrieval bases. Acquisition/schema graph
  interpretation remain subsequent work.

- Add one logical `.form(...)` request path for finite named URL-encoded and
  multipart/form-data bodies, sharing existing preparation, credentials,
  cancellation and invocation behavior. Add `FormField`, `FormValue`, name-free
  `Part`, borrowed/shared `FiniteBytes`, and corrective `FormReason` diagnostics.
- Preserve exact JSON/numeric values, declared media choices and edition-specific
  encoding semantics; generate bounded collision-checked multipart framing.
- Move authoritative body field descriptors onto each `MediaDescription`. Add
  partial/opaque source-aware issues and distinguish protocol-required fields
  from schema-required hints. This is an unpublished breaking descriptor change.
- Add independent finite form field/part/metadata/work/boundary limits. Keep raw
  input and the existing JSON API; richer styles, codings, schema-reference facts,
  structured multipart and streams remain explicit open work. See FORMS.md.
