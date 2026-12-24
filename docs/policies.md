# Client policy register

The OpenAPI specifications and the RFCs they rely on are the client's only
behavioral authority. This register records existing Rust choices where those
standards do not determine a unique client behavior or host representation.
It introduces no new behavior. The single [capability and policy matrix](../rust/client/CAPABILITIES.md) records supported shapes, normative authority, implementation evidence and verification scope. Standard-mandated edition interpretation is
outside this register. Every entry cites current documentation and/or existing
implementation/tests. Unsupported profiles are limits, not complete-edition
conformance claims.

Configuration means an existing caller control, not a proposed switch. Some
choices are fixed; the API does not currently make every policy configurable.
A host declaration records capabilities and cannot make an unfaithful host
faithful. See [the API contract](public-api-v1.md) for the supported call flow.

## P01

No implicit redirect following. Core admission requires a host that does not follow redirects; native HTTP and Fetch use manual redirects. Nonopaque 3xx responses remain evidence.

Configuration: Fixed for admitted invocation; there is no redirect-follow switch. The caller can inspect a response, derive the next request with `PreparedRequest::follow_redirect` under [CP25](#cp25-explicit-redirect-step), and invoke it as another admitted call.

Evidence: [Host contract](../rust/client/HOSTS.md), [host restriction tests](../rust/client/tests/host_contract.rs) (`non_replay_restrictions_precede_replay_and_opt_in_never_relaxes_them`), [native redirect test](../rust/reqwest/tests/real_http.rs) (`redirects_are_evidence_and_never_followed`), [redirect step tests](../rust/client/tests/redirect_step.rs) (`each_hop_is_a_separate_admitted_call_and_the_step_never_sends`).

## P02

No ambient authentication. Credentials are explicitly supplied by scheme name and are scoped to permitted origins. Native automatic cookies/authentication and proxies from the environment or system settings are disabled; the native companion uses a proxy only when the host supplies one. Fetch omits ambient credentials.

Configuration: Use `Credential::bearer(token, origins)`, `basic(username, password, origins)` or `api_key(value, origins)`, then `credential(scheme, credential)`. `PreparedRequest::credential_schemes()` names the schemes whose credentials a request carries. A native proxy is the host's explicit `ClientBuilder::proxy(proxy::Proxy)`. Ambient authentication and ambient proxies cannot be enabled through core admission or these companions.

Evidence: [API guide](../rust/client/README.md), [native host profile](../rust/reqwest/README.md), [Fetch profile](../rust/fetch/README.md), [host admission tests](../rust/client/tests/host_contract.rs), [applied credential tests](../rust/client/tests/credential_schemes.rs), [native proxy tests](../rust/reqwest/tests/proxy.rs), [no ambient proxy](../rust/reqwest/tests/no_ambient_proxy.rs).

## P03

Core enters a supplied callback at most once and never retries. Default admission requires a no-replay declaration. Such a declaration permits proven-unsent recovery, but no repetition after serialization began or may have begun.

Configuration: `ReplayPolicy::AllowHostManaged` explicitly admits a host without the no-replay declaration, preserving all other restrictions and recording host-managed assurance. It does not bound network attempts or enable a core retry loop.

Evidence: [Host contract](../rust/client/HOSTS.md), [replay tests](../rust/client/tests/host_contract.rs), [native recovery profile](../rust/reqwest/README.md).

## P04

Automatic server election accepts exactly one usable effective server. Multiple usable servers produce `AmbiguousSelection`; authored order is not a tie-breaker.

Configuration: Use builder `server(index)` and `server_variable(name, value)` setters, or replace the effective servers with `base_url(url)`, an absolute http or https URL without userinfo, query or fragment that every origin check then uses; `base_url` refuses alongside the other two. A transport configured once for many calls supplies `default_server(index)` or `default_base_url(url)` instead, which stand in only when the request makes no `server` or `base_url` election of its own; the native companion's `ClientBuilder::server` and `ClientBuilder::base_url` do this. A default index applies to each operation's effective servers, and one an operation does not have refuses with `InvalidSelection`. The automatic election rule is fixed.

Evidence: [Selection and server implementation](../rust/client/src/prepare.rs) (`choose_server`), [selection recovery tests](../rust/client/tests/quality_repairs.rs) (`r09_corrective_input_selection_and_limits`), [base URL tests](../rust/client/tests/preparation_policy.rs) (`a_base_url_replaces_the_effective_servers`, `a_base_url_must_be_an_absolute_http_url_without_userinfo_query_or_fragment`, `a_base_url_leaves_no_server_to_elect`, `a_default_server_or_base_url_stands_in_until_the_request_elects_its_own`), [native client defaults](../rust/reqwest/tests/send.rs) (`a_default_server_or_base_url_applies_unless_the_request_elects_its_own`).

## P05

Automatic request media election counts concrete declarations compatible with the supplied body. A JSON body is compatible with `application/json` and with any type whose subtype ends in `+json` ([RFC6839 §3.1](https://www.rfc-editor.org/rfc/rfc6839#section-3.1)). Named forms use a unique multipart/form-data or URL-encoded declaration. Finished bytes require a settled concrete type and may carry an OpenAPI 3.2 sequential representation. JSON prefers application/json to text/json and can supply application/json for a sole matching range. Multiple remaining choices require an election.

Configuration: Use builder `media(concrete_type)`. Selected media still must match the declaration and body representation.

Evidence: [Preparation policy tests](../rust/client/tests/preparation_policy.rs) (`automatic_media_election_counts_body_compatible_choices`, `a_json_structured_suffix_is_json_under_any_top_level_type`, `explicit_media_selection_keeps_range_and_body_compatibility_rules`).

## P06

Multiple authored security alternatives require an explicit election, including an anonymous alternative. Supplied credentials never elect an OR branch.

Swagger 2.0 and OpenAPI 3.0 require authors to leave the lists for non-OAuth schemes empty (OpenAPI 3.0 also allows scopes for OpenID Connect). The client preserves authored scope lists in descriptions and prepares requests independently of those lists.

Configuration: Use builder `security(index)` and provide every credential required by the selected alternative. The no-credential-election rule is fixed.

Evidence: [Preparation policy tests](../rust/client/tests/preparation_policy.rs) (`security_alternatives_require_an_election_independent_of_credentials`).

## P07

Duplicate decoded object/mapping keys refuse. JSON syntax fallback to YAML cannot bypass duplicate-name refusal. Caller-serialized JSON duplicate keys use the same exact-parser refusal. Direct forms reject repeated logical fields before their value callbacks with `InvalidSelection` / `Form(DuplicateField)`.

Configuration: Fixed; no first-key/last-key-wins mode.

Evidence: [Loading profile](../rust/client/LOADING.md), [exact parser](../rust/client/src/value.rs) (`exact::Value::parse`), [YAML duplicate branch](../rust/client/src/yaml.rs), [Serde duplicate test](../rust/client/tests/serializable.rs) (`duplicates_use_existing_exact_parser_with_complete_constructed_source`).

## P08

OpenAPI reference resolution applies RFC 3986 literal-dot removal without general normalization. Completed operation path segments equal to `.` or `..` refuse, including segments composed from template and input bytes. The core preserves encoded dots in those paths. Client policy also refuses an empty path substitution and a substitution selecting a concrete sibling with the same server and method. HTTP redirect targets follow [CP25](#cp25-explicit-redirect-step).

Configuration: Literal completed-segment refusal is fixed. `HostCapabilities::encoded_dot_segments` declares whether a supplied host preserves encoded segments. Native HTTP refuses any target its URL parser changes, including normalized encoded dots; this has no opt-out.

Evidence: [URI implementation](../rust/client/src/uri.rs), [dot-segment tests](../rust/client/tests/preparation_policy.rs) (`complete_literal_dot_segments_refuse_including_composed_values`, `empty_embedded_and_encoded_segments_keep_their_exact_targets`), [native profile](../rust/reqwest/README.md).

## P09

JSON number tokens remain exact; YAML numeric normalization preserves mathematical value without binary floating-point conversion. Numeric conveniences are checked. Typed Serde projection follows the caller's target numeric type, which may round or refuse.

Configuration: Exact retention is fixed. Callers choose exact values, checked numeric conversion or ordinary typed projection and can configure conversion-work limits. No implicit lossy-conversion switch exists.

Evidence: [Loading profile](../rust/client/LOADING.md), [numeric conversion tests](../rust/client/tests/quality_repairs.rs) (`r08_numeric_reasons_and_exact_policy`), [Serde numeric tests](../rust/client/tests/serializable.rs) (`numbers_keep_exact_integer_and_finite_float_representation`), [native typed example](../rust/reqwest/README.md).

## P10

Loading uses the documented finite YAML 1.2 Core-schema profile: one document, scalar mapping keys read as their text (the YAML Failsafe reading OpenAPI 3.0.4 and 3.1.2 §4.2 give keys), JSON-compatible standard tags and acyclic bounded aliases. Unpaired JSON surrogate escapes refuse. YAML 1.1 boolean spellings remain strings; merge tags are unsupported.

Configuration: Profile and Unicode refusal are fixed. `ResourceInput::yaml_keys(YamlKeys::Strings)` refuses keys that do not resolve to strings under the Core schema. Configure source/normalized-byte, node, depth, alias-step and number-conversion limits.

Evidence: [Loading profile](../rust/client/LOADING.md), [YAML tests](../rust/client/tests/yaml_loading.rs), [YAML adapter](../rust/client/src/yaml.rs), [JSON parser contract](../rust/client/src/value.rs).

## P11

Style-based URI spaces use `%20`; content query parameters and URL forms use `+`. Tuple encoding and style encoding retain their documented distinct spellings. Reserved expansion is component-safe and never recursively decodes percent triples.

Configuration: Fixed spelling/profile; authored style and applicable `allowReserved` choose the supported OpenAPI mode, not an arbitrary escaper.

Evidence: [Serialization profile](../rust/client/SERIALIZATION.md), [shared serialization tests](../rust/client/tests/shared_serialization.rs), [serializer](../rust/client/src/style.rs).

## P12

Ambiguous style delimiters refuse rather than inferring a service convention: brackets in deepObject names, raw dots in exploded labels and active space/pipe delimiters in collection members/keys.

Configuration: Fixed; no custom-delimiter inference or override. Choose a supported declaration/value representation.

Evidence: [Serialization profile](../rust/client/SERIALIZATION.md), [boundary tests](../rust/client/tests/serialization_s2a_boundaries.rs), [serializer](../rust/client/src/style.rs).

## P13

A style-based parameter value that is null, an empty array or an empty object is undefined ([RFC6570 §2.3](https://www.rfc-editor.org/rfc/rfc6570#section-2.3)), and an expansion leaves it out ([§3.2.1](https://www.rfc-editor.org/rfc/rfc6570#section-3.2.1)): an optional parameter is omitted from the request and a required one refuses with `MissingInput`. Empty form collections emit nothing. An empty string is defined and is sent, subject to completed path-segment checks. A collection that holds null still refuses, since its member has no expansion. Content parameters keep their own rule: the value is a representation, so JSON `null`, `[]` and `{}` are sent. Swagger 2.0 parameters have no RFC 6570 expansion and are unchanged. The OAS style example tables (3.1.2 §4.8.12.6) show `;color`, `.` and `color=` in their `undefined` column, which are RFC 6570's expansions of an empty string; the client follows RFC 6570, which defines the styles, and OAS Appendix C.4.3, which leaves an empty object out.

Configuration: Fixed in the supported serializer; no empty-collection convention switch.

Evidence: [Serialization profile](../rust/client/SERIALIZATION.md), [boundary test](../rust/client/tests/serialization_s2a_boundaries.rs) (`empty_collections_are_undefined_and_completed_dot_segments_keep_existing_policy`), [shared serialization tests](../rust/client/tests/shared_serialization.rs) (`an_undefined_style_value_is_left_out_and_a_required_one_is_missing`).

## P14

Work and retained data have explicit finite admission bounds. Source bytes and normalized YAML bytes are independently limited. Retained response bodies and headers have independent admission facts; host/parser allocation is outside these retained-byte promises.

Configuration: Set `Limits` and `GraphLimits` for their documented scopes. Adapters consume the immutable `response_admission()` view; they cannot turn it into a host-memory bound.

Evidence: [Loading bounds](../rust/client/LOADING.md), [graph bounds](../rust/client/GRAPH.md), [host admission contract](../rust/client/HOSTS.md), [limits implementation](../rust/client/src/value.rs), [response admission tests](../rust/client/tests/response_admission.rs).

## P15

Invocation preserves immutable native evidence. Borrowed reads return actual execution diagnostics before cancellation, then invalid evidence, HttpStatus and, for the JSON reads, body/projection errors. Body admission retains Unspecified-header acceptance; known metadata cutoff refuses with `IncompleteHeaders`.

Configuration: Choose `received_2xx_json` or `received_2xx_json_exact` for received 2xx acceptance with uncertain upload, `received_2xx` for a received 2xx whose body is not read, and `body_json` for independent body admission. Check Complete upload explicitly when required.

Evidence: [Outcome reads](../rust/client/src/transport.rs), [private strict policy example](../rust/client/tests/support/strict_json.rs), [outcome tests](../rust/client/tests/response_reads.rs), [host metadata contract](../rust/client/HOSTS.md), [admission tests](../rust/client/tests/response_admission.rs).

## P16

Loading and reference inspection use supplied bytes only. Missing resources produce corrective needs; loading never authorizes file/network retrieval or reuses invocation credentials. Preparation performs no schema evaluation or default insertion.

Configuration: Supply resources and retrieval identities through `graph::DocumentBuilder`, then build a new snapshot. Acquisition and any application validation/default policy remain caller-owned; there is no implicit-acquisition/default switch.

Evidence: [Loading profile](../rust/client/LOADING.md), [resource graph](../rust/client/GRAPH.md), [graph tests](../rust/client/tests/resource_graph.rs), [API guide](../rust/client/README.md).

## CP17: Corrective diagnostics

Structured reasons/context, owning source positions and safe formatting are client
contracts. Actual diagnostics survive Outcome reads; source/detail/location access
is explicit. Wrap errors to add application context. See matrix D01 and R02.

## CP18: Immutable ownership

Values and descriptors own their sources; graph snapshots stay immutable. Callback
requests retain the graph and share their body Arc. Borrowed Outcome reads share
exact decoding and run user projection outside the cache lock. API names, ownership
and cache layout are client choices. See matrix V01, G01, S01 and H01.

## CP19: Checked caller input

Eager Serde admission, aggregate bounds, duplicate refusal and first-error latching
are client choices. Native defaults are appended after caller setters without
implicit overriding. Select cancellation before setters; caller callbacks cannot
be preempted. See matrix V02, V03 and H02.

## CP20: Finite serialization and declaration facts

The Rust 3.2 profile accepts the documented [nested URL form and positional
mixed shapes](../rust/client/SERIALIZATION.md) inside named multipart fields.
Unsupported codings, top-level positional multipart, deeper encodings and
unavailable relevant schema facts refuse.
Static facts do not validate instances, select branches or insert defaults. Within
an admitted minor family, the applied patch clarification is fixed and original
version spelling is retained. See matrix L01, S01, E01, T01, T02 and F01.

## CP21: Host representation and lifecycle

The native HTTP/1.1 and Fetch Browser/Worker profiles are client platform policies.
Deadlines, trust roots, a default User-Agent, explicit proxies, bounded delivery,
pool/recovery, replay elections and local cleanup do not prove wire identity,
remote completion or remote rollback. See matrix H01–H10 for configuration and
measured qualification scope.

## CP22: Inspection and discovery

Bounded inventory, snapshot identity, explicit fragment layouts, resource needs,
unknown-field tolerance and Path Item conflict handling are client policies around
the edition's declarations. Unknown schema dialects stay opaque. Supply missing
bytes/layout and reacquire handles after rebuilding. See matrix I01, G01 and S01.

## CP23: Application acceptance

Received-2xx reads permit uncertain upload; independent body reads permit non-2xx
inspection. Diagnostic/cancellation/evidence/status/decode priority is a client
contract. Applications can require Complete upload explicitly. See matrix R01/R02.

## CP24: Server/path boundary bytes

Resolve and expand the server, then append the complete operation path. At a
slash/slash boundary remove exactly one final server slash; preserve all other
repeated/trailing slashes. OpenAPI specifies appending without fixing those bytes.
This is client policy, configurable only through server/variable election or a base URL. See B01.

## CP25: Explicit redirect step

`PreparedRequest::follow_redirect(&outcome)` derives the request that follows a 301, 302, 303, 307 or 308 response and sends nothing. No response, any other status (including 300, 304 and 305) or no `Location` field returns `None`: the outcome is final. 301 and 302 turn POST into GET without content and keep any other method and content; 303 turns every method but GET and HEAD into GET without content, and a GET or HEAD keeps its method and any content; 307 and 308 keep the method and content. Dropping content also drops the `Content-Type`, `Content-Encoding`, `Content-Language` and `Content-Location` fields. These are the Fetch standard's rules, which [RFC9110 §15.4](https://www.rfc-editor.org/rfc/rfc9110#section-15.4) describes as where practice converged; following a redirect is optional there.

The step uses the request target as the base URL, resolves `Location` and serializes the result without its fragment. Native and Fetch compare the prepared target with their own URL serialization before sending. The URL Standard gives both hosts the same spelling, including `%27` for a query apostrophe, a decoded domain, dotted-decimal IPv4 and compressed IPv6. Both literal and percent-encoded dot segments shorten the redirect path. OpenAPI references and operation paths follow [P08](#p08). The serialized target must pass the client's HTTP(S) destination check, including a host and no userinfo. A redirect from https to http refuses. [URL Standard](https://url.spec.whatwg.org/#url-parsing)

The next target is the resolved `Location` and nothing else ([RFC9110 §15.4](https://www.rfc-editor.org/rfc/rfc9110#section-15.4) replaces the target URI with it): the step adds no query pair and removes none. A query credential is part of the target the `Location` replaces, so it reaches the next request only when the `Location` carries it, as a query-preserving redirect does. A credential the derived request would carry still keeps to its origin grant: when the `Location` repeats a query API key for an origin the credential does not allow, the step derives nothing and refuses with `CredentialOrigin`, naming the scheme in a `Credential` context, and the redirect response stays the final outcome, which can still be inspected. A key that a literal pair of the Paths key writes is published in the description and is no credential here. On the same origin (scheme, host and effective port, compared as credential origins are) the request keeps its header fields, so credentials applied in a header or a cookie stay, still within their origin grants. On another origin the step removes every credential applied in a header or a cookie, together with every field the caller marked sensitive (a `Header::sensitive` field, or a header parameter set with `RequestBuilder::sensitive_parameter`), every `Authorization` and `Proxy-Authorization` field (whose values consist of credentials, [RFC9110 §11.6.2](https://www.rfc-editor.org/rfc/rfc9110#section-11.6.2) and [§11.7.2](https://www.rfc-editor.org/rfc/rfc9110#section-11.7.2)) and every `Cookie` field. A removed field does not return on a later hop. The derived request's `credential_schemes()` names only the credentials it still carries: a header or cookie credential while its field remains, and a query API key while a pair of the target's query percent-decodes to the key's name and value.

Each derived request records how many redirects led to it; deriving one past `Limits::redirects` (default 20, the Fetch standard's limit) refuses. The step requires `HeaderDelivery::Complete` evidence with no core omission, so a truncated header list cannot hide or forge a `Location`, and it does not read the body. A Browser opaque redirect has no status or `Location`; the step refuses it with `OpaqueRedirect` instead of guessing.

Configuration: `Limits::redirects` bounds a chain. The method, content, credential, cookie and downgrade rules are fixed; to send a credential to another origin, include that origin in its grant or prepare a new request with it. Each derived request is a separate call the caller chooses to make, through the same host admission as any request.

Evidence: [redirect step tests](../rust/client/tests/redirect_step.rs), [native loopback tests](../rust/reqwest/tests/real_http.rs) (`redirect_step_follows_a_native_chain_explicitly`, `redirect_locations_reach_loopback_with_the_url_standard_target`), [Fetch host probe](../rust/qualification/host/fetch-probes.mjs) (`redirect-step`), [host contract](../rust/client/HOSTS.md).

## CP26: Query and cookie pair order

Preparation writes query pairs, and cookie pairs, in effective parameter order, then the API keys of the elected security alternative. Effective parameter order is the Path Item's `parameters` in array order, with each one the Operation overrides replaced in place by the Operation's declaration, then the Operation's remaining parameters in array order. The order in which values are supplied to the builder does not matter. API keys follow in ascending order of security scheme name, compared by UTF-16 code units: a Security Requirement Object is a map, so its member order carries no meaning and does not change the request. OpenAPI fixes neither order. The value of a header parameter or header API key named `Cookie` goes before the cookie pairs in the one `Cookie` field.

Configuration: Fixed.

Evidence: [parameter merging tests](../rust/client/tests/parameter_merging.rs) (`query_and_cookie_pairs_follow_effective_parameters_then_api_keys_by_scheme_name`, `a_value_for_the_whole_cookie_field_goes_before_the_pairs`, `overrides_keep_source_order_provenance_and_location_identity`).

The optional companions impose additional documented host restrictions. Native
HTTP timeout and trust-root configuration is in the
[native guide](../rust/reqwest/README.md); Browser/Worker representation and
replay limits are in the [Fetch guide](../rust/fetch/README.md). A configurable
deadline or admission bound does not waive a fidelity restriction.

## CP27

**Reference in an operation.** No edition defines a `$ref` in an Operation Object, and none says what to do with one. The client ignores it and reads nothing from its target, so the target's parameters, servers, security, body and responses are absent from the request. `describe()` and the prepared request report it in `ignored_reference`. [OpenAPI Operation Object](https://spec.openapis.org/oas/v3.1.2.html#operation-object).

**Undefined styles.** For query and named forms, a caller may choose brackets, indices, repeat or comma when OpenAPI leaves a shape open. A scalar under `deepObject` uses the field name in 3.0 and 3.1, and 3.2 admits only an object there. An explicit or omitted `explode` has the same effect. Nested names preserve the style's starting name. Object keys follow UTF-16 order and numeric style data use exact plain decimal. A nested value with no representation refuses. Distinct fields can emit the same name in declaration order in 3.0 and 3.1. Edition 3.2 refuses that collision. A chosen format applies only to values whose style leaves the representation open. [OpenAPI serialization](https://spec.openapis.org/oas/v3.2.1.html#style-values) and [RFC 8785 §3.2.3](https://www.rfc-editor.org/rfc/rfc8785#section-3.2.3).

**Paths keys.** Lookup uses the authored key. The wire target uses its escaped path and query, ending before the fragment. Literal query pairs supply matching parameters. Expressions consume their parameter at that position. A partly supplied pair refuses. A concrete path takes precedence for the same method at its server. Empty expansions, dot segments and backslashes refuse. [OpenAPI Paths Object](https://spec.openapis.org/oas/v3.2.1.html#paths-object) and [RFC 3986 §3](https://www.rfc-editor.org/rfc/rfc3986#section-3).

**Content maps.** Malformed keys stay visible in inspection. A caller can complete a sole malformed request key with a concrete type. A caller's Accept keeps its place and bypasses automatic negotiation. Generated ranges are deduplicated and sorted. Entries containing a quality weight are skipped. Selected success media can be combined with ranges for specified failure statuses, using exact, class and default response precedence. [OpenAPI Responses Object](https://spec.openapis.org/oas/v3.1.2.html#responses-object) and [RFC 9110 §12.5.1](https://www.rfc-editor.org/rfc/rfc9110#section-12.5.1).

**Transfer codings.** A declared non-identity multipart coding sends the supplied encoded text and one transfer header. The identity codings `7bit`, `8bit` and `binary` send supplied bytes unchanged or decode a canonical Base64 string. A 3.0 byte field declares Base64. [OpenAPI Encoding Object](https://spec.openapis.org/oas/v3.1.2.html#encoding-object), [RFC 2045 §6](https://www.rfc-editor.org/rfc/rfc2045#section-6) and [RFC 7578 §4.7](https://www.rfc-editor.org/rfc/rfc7578#section-4.7).

**URL-encoded field media.** A concrete list with one wire representation needs no election. A range or a list with different representations takes an explicit choice. [OpenAPI Encoding Object](https://spec.openapis.org/oas/v3.1.2.html#encoding-object).

**Shared credentials.** Within one alternative, matching credential forms and fields take one value. Header names compare case-insensitively. Only credentials granted for the destination participate. A parameter and an API key with the same location and name share a field. The parameter's supplied value or literal query pair takes precedence. A literal pair is part of the description, so it satisfies its scheme and is not recorded as a credential. A credential can supply a required parameter, including one outside the selected alternative, or an optional parameter needed for that alternative. Equal supplied values retain the intersection of their origin grants. Conflicts name the schemes. [OpenAPI Security Requirement Object](https://spec.openapis.org/oas/v3.1.2.html#security-requirement-object).
