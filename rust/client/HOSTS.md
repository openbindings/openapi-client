# Supplied-host contract

The core enters a supplied `FnOnce` callback at most once. A callback may use a
platform that retransmits or repeats requests; callback entry alone cannot count
network attempts or prove server receipt. The host declaration, caller replay
permission, recorded admission, upload evidence, cancellation and application
acceptance are independent facts.

## Preparing a builder in a custom transport

Any transport can consume a checked `RequestBuilder` through the public
`advanced::prepare(request) -> (Result<PreparedRequest, Diagnostic>, Cancellation)`.
Native and Fetch use exactly this route; it needs no feature or privileged access.
Keeping the token outside the Result preserves independent cancellation evidence
even when preparation fails. It is the builder's selected token, or its fresh
uncancelled default. Preparation does not rerun user serialization or perform I/O.

Apply any transport-wide scoped credentials with `request.credential(...)` before
this call. Duplicate defaults/per-call assignments refuse instead of overriding.
The native companion applies configured credentials, in their configured order,
inside `send`, after the caller's eager setters and before `advanced::prepare`.
Custom transports using defaults should follow this order. Serialization can run
once before a credential duplicate is detected; preparation never reruns it.
The first setter failure remains primary, so a non-finite body takes precedence
over duplicate defaults. Assignment indices and aggregate-input byte accounting
also follow setter order: a default added after a body can exceed the budget in
`CallerInput` rather than the body's `Construction` context. This ordering is
client policy, not an OpenAPI requirement.
A transport configured with a default server applies it with
`request.default_server(index)` or `request.default_base_url(url)`, which stand in
only when the request makes no `server` or `base_url` election of its own; the
native companion's `ClientBuilder::server` and `ClientBuilder::base_url` do this
inside `send`, after the configured credentials.
On success, custom hosts work from PreparedRequest and pass the returned token to
`invoke` or `invoke_with_replay`; retain the actual preparation Diagnostic on
failure. This strict callback example supports both Send and local host futures:

```rust
use dynamic_openapi_client::{advanced, Cancellation, Outcome, RequestBuilder};
use dynamic_openapi_client::transport::{HostCapabilities, PreparedRequest, TransportResult};
use std::future::Future;

async fn send<F, Fut>(request: RequestBuilder, capabilities: &HostCapabilities, host: F) -> Outcome
where
    F: FnOnce(PreparedRequest, Cancellation) -> Fut,
    Fut: Future<Output = TransportResult>,
{
    let (prepared, cancellation) = advanced::prepare(request);
    match prepared {
        Ok(prepared) => prepared.invoke(cancellation, capabilities, host).await,
        Err(error) => Outcome::not_dispatched(error, cancellation.is_cancelled(), None),
    }
}
```

A host needing host-managed replay must instead take an explicit ReplayPolicy
and use `invoke_with_replay`. Preparation grants no replay permission. An
application that prepares requests itself can still call `RequestBuilder::prepare`
and later choose an explicit execution token when handing them to a transport.

`HostCapabilities::admit` and `PreparedRequest::invoke` require
`ReplayPolicy::RequireNoReplay`. The explicit `admit_with_replay` and
`invoke_with_replay` methods accept a caller policy and share the same
implementation as those defaults. `AllowHostManaged` admits a false `no_retries`
declaration without modifying that declaration or weakening other capabilities.
A host that declares `no_retries` still records `NoReplayDeclared` under either
policy. Otherwise explicit permission records `HostManaged`.

```rust
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, exact::*, form::*, graph::*, inspect::*, schema::*, source::*, transport::*};
# async fn call(request: &PreparedRequest) -> Outcome {
let mut host = HostCapabilities::programmable();
host.no_retries = false; // This supplied callback cannot promise strict replay.
request.invoke_with_replay(
    Cancellation::default(), &host, ReplayPolicy::AllowHostManaged,
    |_, _| async {
        // Synthetic evidence; a real adapter declares its own fidelity.
        TransportResult {
            response: Some(ResponseInput::new(
                200, vec![], b"".as_slice().into(),
                BodyState::Complete, Provenance::Unknown,
            )),
            upload: UploadState::Unknown, error_detail: None,
        }
    },
).await
# }
```

Admission checks redirects, ambient authentication, target preservation, encoded
dot segments and forbidden supplied headers before replay; it also validates
representable target/header data before replay. `DiagnosticReason::Host` carries
controlled reasons, with no names or values. A Replay refusal identifies the
remaining **core** replay-policy obstacle; an adapter's subsequent preflight can
still refuse a method, body or backend representation. Cancellation already
observed before invocation takes precedence over admission.

`Outcome::replay_assurance()` is private recorded evidence. It is absent before
callback entry, including `Outcome::not_dispatched`, and retained after entry
for successful responses, HTTP errors, opaque redirects, missing/invalid evidence
and callback failures. Outcome is immutable; its borrowed reads preserve that
record and never manufacture upload completion or
remote cancellation. Arbitrary adapter detail remains explicit-access only.
External adapters may construct a controlled refusal using
`let error: Diagnostic = HostRefusal::ForbiddenHeader.into();`.

`HeaderFidelity` describes supplied structured metadata. `Unknown` asserts no
completeness, spelling/order or combination properties. `HostProcessed` permits
normalization, combination, ordering and filtering by the host. `ExactFields`
is an explicit assertion that received structured field names, value bytes,
duplicates and order are preserved without host omission. It does not promise
raw HTTP framing, whitespace, transport-protocol bytes or response trailers.

Callbacks receive an owned clone of `PreparedRequest`. Its body getter exposes
`Option<&Arc<[u8]>>`, so native hosts can share the payload without copying bytes.
Saving this request extends the lifetime of its operation, compiled declarations
and source graph. Extract needed transport facts and release the request when
those owners are unnecessary; retaining only a body Arc does not retain the graph.

`PreparedRequest::credential_schemes()` names the security schemes whose
credentials the request carries, in ascending order. They are the schemes of the
elected security alternative, which preparation applies once each: HTTP Basic and
bearer credentials, and OAuth 2.0 or OpenID Connect tokens, in `Authorization`; API
keys in their header, query pair or `Cookie` pair. The list is empty for an
anonymous request, and a supplied credential the elected alternative does not use
is neither applied nor listed. Header and cookie credentials sit in fields marked
sensitive, but a query credential is only in `target()`, so a host that redacts or
attributes credentials reads this list together with the described schemes rather
than inferring from fields. The names are not secret. A request derived by the
redirect step lists only what it still carries; see below. A declared header
parameter set with `RequestBuilder::sensitive_parameter` is also in a field
marked sensitive.

`PreparedRequest::response_admission()` returns one immutable view for adapters: retained body bytes, the bytes of a body read as it
arrives, header entries and header bytes. These map to `Limits::body_bytes`,
`Limits::stream_bytes`, `Limits::headers` and the existing `Limits::document_bytes`
policy. An adapter that keeps only a prefix of a body applies the second in place of
the first. Header bytes sum UTF-8 name bytes plus value bytes,
excluding HTTP framing. Inspect host-owned sizes before making core copies. An
exact count/byte limit requires observing EOF or one extra entry to distinguish
completion; stop on the first inadmissible entry. Host/parser buffering is separate.

`HeaderDelivery` is independent evidence about enumerating the fields exposed by
the host. `Unspecified` is the constructor default and adds no acceptance refusal;
`Complete` records observed EOF; `Incomplete` records a known cutoff. It cannot
establish absence of CORS filtering, combination, or other host transformations.
`Outcome::header_delivery()` preserves this supplied fact after core admission.
Core bounds may omit supplied entries under any fidelity declaration;
`omitted_header_lines()` counts only those actual entries despite its historical
name. Its zero value does not imply complete adapter delivery or wire fidelity.

A truthful adapter cutoff or any core omission leaves raw evidence usable and
alone does not create an `Outcome::error()` diagnostic or transport detail. JSON refuses with
`IncompleteHeaders`, including when the core omission count is zero. Omitted,
uninspected fields remain unclassified. Opaque evidence takes priority, followed
by invalid status/retained fields or the contradictory `ExactFields` plus
`Incomplete` assertion (`InvalidHostEvidence`); then known metadata incompleteness,
body completeness, media and coding checks. A body cut off at `Limits::body_bytes`,
by the host or by the core, refuses with `IncompleteBody` and the reason `Limit` of
kind `BodyBytes`: `maximum` is the bound and `actual` the lower bound one byte past
it. A body read as it arrives and stopped at `Limits::stream_bytes` has the kind
`StreamBytes` instead. A failed body, or one the host truncated short of the bound, has no reason.
JSON media is `application/json` or any type whose subtype ends in `+json`, the
same rule request bodies use. The named JSON reads retain
their separate execution-diagnostic/cancellation/evidence/status/decode priority and preserve
the decode result. Metadata cutoff/conversion failure alone must not be passed as
`TransportResult::error_detail`, which reports transport failure.

A failure has the code `TransportFailure`. With no response and `UploadState::NotStarted` it
has the code `NotSent`: nothing of the request left the host, as when no connection could be
made. No earlier request of a chain was sent either, since a request derived by
`follow_redirect` keeps `TransportFailure`. Report `NotStarted` only where no attempt sent
anything, which a host that resends by itself must know of each attempt.

Complete decoded JSON can succeed with Unknown/HostProcessed fidelity and
Unspecified delivery. A combined invalid Content-Type is not heuristically split.
Body `Provenance` independently determines whether listed codings remain unresolved.
Nonopaque 3xx responses are ordinary evidence, not opaque redirects; see
[following a redirect](#following-a-redirect) to derive the next request from one.

The native companion uses strict defaults and retains its existing never-replay
policy after serialization may have begun. Its proven-unsent connection recovery
exception is unchanged. HeaderMap evidence is HostProcessed. The disposable
Fetch qualification bridge also marks delivered metadata HostProcessed, but its
historical programmable declaration is not qualified as a Fetch replay promise.
The optional [Fetch companion](https://github.com/openbindings/openapi-client/blob/main/rust/fetch/README.md) declares Browser/Worker
restrictions and requires an explicit replay policy. Its complete host/resource
qualification and a supported TypeScript API remain open work. No H0 callback
test establishes those host or product capabilities.

The controlled `Unavailable`, `Method` and `RequestBody` host refusal reasons
support adapter preflight without arbitrary platform rejection text or fabricated
authored ranges. Prepared operation/source inspection remains available to callers.
The executable `response_admission` example demonstrates bounded supplied evidence
and corrective access without network I/O.

`Provenance::HostDelivered` interprets bytes exactly as exposed by the selected
host body stream, without claiming wire equality or content decompression.
Fetch selects it before parsing for every body. The native companion also
uses it for the bounded prefix of a gzip layer that exceeded the body limit.
The existing JSON methods retain Content-Encoding as metadata and parse these
bytes directly: valid JSON with stale gzip or an unknown label can succeed;
encoded binary fails exact parsing. No sniffing or decompression retry occurs.
All other admission and outcome guards apply. Exact JSON positions are relative
to these delivered bytes. Wire, Decoded and Unknown keep their existing semantics;
the native companion defaults to Wire and can opt into gzip decoding. A successful parse never upgrades provenance.

## Custom callback example

Apply it after invoking the supplied transport:

```rust
use dynamic_openapi_client::*;
use dynamic_openapi_client::{diagnostics::*, exact::*, form::*, graph::*, inspect::*, schema::*, source::*, transport::*};
async fn inspect_and_call(text: &[u8]) -> Result<(Outcome, Value), Box<dyn std::error::Error>> {
    let document = Document::parse(text, Some("https://api.example/openapi.json"), Limits::default())?;
    let operation = document.operation_id("listItems")?;
    let request = operation.request().prepare()?;
    drop(document); // The operation and request retain their owners.
    let outcome = request.invoke(
        Cancellation::default(), &HostCapabilities::programmable(),
        |request, cancellation| async move {
            // Finite fixture transport; supply a qualified host for real I/O.
            assert!(!cancellation.is_cancelled());
            assert_eq!(request.method(), Method::Get);
            TransportResult {
                response: Some(ResponseInput::new(
                    200, vec![Header::new("Content-Type", "application/json")],
                    br#"{"count":9007199254740993}"#.as_slice().into(),
                    BodyState::Complete, Provenance::Wire,
                )), upload: UploadState::Complete, error_detail: None,
            }
        },
    ).await;
    let json = outcome.received_2xx_json_exact()?;
    Ok((outcome, json))
}
```

These are client host and acceptance policies. HTTP field/coding/status semantics
come from [RFC9110 §§5, 8, 15](https://www.rfc-editor.org/rfc/rfc9110#section-5);
2xx means successful HTTP status, not proven complete upload.
Matrix rows H01–H10 and R01–R02 in [CAPABILITIES.md](CAPABILITIES.md) distinguish
core evidence tests, native socket gates and Fetch runtime qualification.

## Following a redirect

Neither the core nor an admitted host follows a redirect. To follow one, derive
the next request from the outcome with `PreparedRequest::follow_redirect` and
invoke it as another call:

```rust
use dynamic_openapi_client::{Cancellation, Diagnostic, Outcome};
use dynamic_openapi_client::transport::{HostCapabilities, PreparedRequest, TransportResult};
use std::future::Future;

async fn follow<F, Fut>(
    prepared: PreparedRequest,
    cancellation: Cancellation,
    host: &HostCapabilities,
    send: F,
) -> Result<Outcome, Diagnostic>
where
    F: Fn(PreparedRequest, Cancellation) -> Fut,
    Fut: Future<Output = TransportResult>,
{
    let mut request = prepared;
    let mut outcome = request.invoke(cancellation.clone(), host, &send).await;
    while let Some(next) = request.follow_redirect(&outcome)? {
        request = next;
        outcome = request.invoke(cancellation.clone(), host, &send).await;
    }
    Ok(outcome)
}
```

The step performs no I/O. `Ok(None)` means there is no redirect to follow: no
response arrived, the status is not 301, 302, 303, 307 or 308, or there is no
`Location` field. Each hop is a new request the server asked for, not a replay:
it enters its callback once and passes the same admission as any request, and
destination policy, including after DNS resolution, remains the host's at every
hop. The step reads only the status and `Location`, never the body, and it
requires `HeaderDelivery::Complete` with no core omission, so a truncated header
list cannot hide or forge a `Location`. A host whose redirects should be
followable declares complete enumeration; `Unspecified` or `Incomplete` delivery
refuses with `InvalidHostEvidence` and `RedirectRefusal::HeaderDelivery`.

The step resolves `Location` against the request target using the URL Standard
and serializes the result without its fragment. The native and Fetch hosts both
check that their URL parsers preserve the prepared target. For example,
`/a/%2e%2e/b?q='&q=2` gives them `/b?q=%27&q=2` on the same origin.
The step also expands IPv4 shorthand, compresses IPv6 addresses and decodes
percent escapes in hosts. Query pairs keep their order and multiplicity.
OpenAPI references and operation paths retain their literal dot-segment policy.

A derived request's `credential_schemes()` lists only the credentials it still
carries. Header and cookie credentials stay listed while their fields remain, so
not after a hop to another origin, nor a header credential under a content
field's name once its content is dropped. A query API key is listed while a pair
of the new target's query percent-decodes to the key's name and value, which
happens only when the `Location` repeats it. A credential the derived request would
carry must still be granted its origin: a `Location` that repeats a query API key
for another origin refuses with `CredentialOrigin` and a `Credential` context, and
the redirect response stays the final outcome.

The method, content, credential, cookie, downgrade and chain-limit rules are
client policy [CP25](https://github.com/openbindings/openapi-client/blob/main/docs/policies.md#cp25-explicit-redirect-step). An unusable
`Location` and an https to http redirect refuse with `InvalidDestination` and
`RedirectRefusal::Location` or `RedirectRefusal::Downgrade`; a chain past
`Limits::redirects` (default 20) refuses with a `Limit` of `LimitKind::Redirects`.

Native HTTP and custom hosts deliver real 3xx responses with their headers. The
Fetch Worker profile does too: workerd returns the actual 3xx response for a manual
redirect, with its `Location`, and the host probe `redirect-step` follows it. A
browser's manual redirect is an opaque response with neither status nor `Location`,
so the step refuses it with `OpaqueRedirect` instead of guessing; a Browser
caller cannot follow a redirect through the step.
