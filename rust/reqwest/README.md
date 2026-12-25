# Optional native HTTP transport

`dynamic-openapi-client-reqwest` connects the independent core's checked request builders to native Tokio HTTP/1.1 and HTTPS. Configure it once, use `Operation::request`, then send without per-call transport callbacks.

These packages are unpublished. From an external project, point Cargo at your checkout (replace the example paths):

```toml
[dependencies]
dynamic-openapi-client = { path = "../openapi-client/rust/client" }
dynamic-openapi-client-reqwest = { path = "../openapi-client/rust/reqwest" }
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

The short caller flow uses a runtime-loaded OpenAPI document and ordinary typed data. The full executable includes a controlled local server:

```no_run
use dynamic_openapi_client::{Credential, Document, Limits, ParameterLocation};
use dynamic_openapi_client_reqwest::Client;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct Create<'a> { name: &'a str, labels: [&'a str; 2] }
#[derive(Deserialize)]
struct Created { id: u64, name: String }

# async fn run(source: &[u8], origin: String) -> Result<(), Box<dyn std::error::Error>> {
let document = Document::parse(source, None, Limits::default())?;
let operation = document.operation_id("create")?;
let client = Client::builder().credential("bearer", Credential::bearer("explicit-caller-token", vec![origin])).build()?;
let body = Create { name: "example", labels: ["local", "typed"] };
let request = operation.request()
    .parameter(ParameterLocation::Query, "mode", &"normal")
    .json(&body);
let outcome = client.send(request).await;
match outcome.received_2xx_json::<Created>() {
    Ok(created) => println!("{}: {}", created.id, created.name),
    Err(refused) => {
        // Status, headers, bytes and Unknown upload remain on outcome.
        // Decode a typed non-2xx body with outcome.body_json()?.deserialize().
        eprintln!("{}", refused);
    }
}
# Ok(()) }
```

Typed projection follows ordinary Serde numeric semantics: floating-point targets can round exact JSON numbers, and out-of-range integer targets refuse. Use `outcome.received_2xx_json_exact()` and its exact tokens when that distinction matters. Finite float input serializes its existing value; conversion cannot recover precision already lost before the call.

Cancel an in-flight call by selecting a cloned `Cancellation` with `request.cancellation(token)` before `send` and calling `cancel()` on the retained handle from another task. This ends the local wait and preserves available response evidence. The complete example triggers cancellation only after its local server receives the request:

```sh
cargo run --manifest-path rust/Cargo.toml -p dynamic-openapi-client-reqwest --example real_http
```

Run this command from the repository root. The [example source](examples/real_http.rs) separates the caller flow from server setup and needs no external service or credentials.

`send` consumes the builder, applies configured credentials once, and prepares and executes with its selected cancellation token. Preparation failures return a non-dispatched Outcome whose JSON acceptance read returns the actual corrective Diagnostic. `Client::new` and `ClientBuilder::build` also return Diagnostic; TLS roots use `tls::Certificate` and proxies `proxy::Proxy`.

Credentials enter core preparation and its origin checks. The adapter never injects authentication afterward. Repeated configured credentials or a configured/per-call assignment for one scheme retain the core's duplicate-assignment refusal. Choose security alternatives and per-call inputs through the existing request builder. Callers provide a Tokio runtime; the core itself requires no HTTP client or executor.

Request setters check and serialize eagerly, before `send` applies configured credentials in their configured order. A body serializer can therefore run once before a duplicate default or configured/per-call credential refuses; preparation does not run it again. The first setter failure stays primary, so a non-finite JSON body refuses before duplicate defaults are considered. Assignment indices and aggregate-input byte accounting follow this same order: adding a default after an admitted body can exceed the input budget at the credential setter (`CallerInput`), instead of during body serialization (`Construction`). These are client input policies, not OpenAPI requirements.

`ClientBuilder::server(index)` elects an authored server, and `ClientBuilder::base_url(url)` replaces the effective servers with one absolute `http` or `https` URL, for every request that makes no `server` or `base_url` election of its own; the request's own election takes precedence, and a later builder call replaces an earlier one. `send` applies the default after the configured credentials through `RequestBuilder::default_server` or `default_base_url`. The index applies to each operation's effective servers, so an operation without it refuses with `InvalidSelection`; a request's `server_variable` values apply to the server it elects. Origin checks use the server the default selects. By default a request with several usable servers must elect one.

For deliberate execution after inspection, use `advanced::execute(&client, &prepared, cancellation)`. It applies no client credential or server defaults; supply them before preparation.

If the caller sets its own deadline, use a fresh `SendProgress` and pass the send future by value to the timeout. Once the timeout drops the future, the handle can still answer whether the request could have been written.

```rust
# use dynamic_openapi_client::{Outcome, RequestBuilder};
# use dynamic_openapi_client_reqwest::{Client, SendProgress};
# use std::time::Duration;
# async fn example(client: &Client, request: RequestBuilder, remaining: Duration) -> Result<Outcome, bool> {
let mut progress = SendProgress::default();
let send = client.send_tracked(request, &mut progress);
tokio::time::timeout(remaining, send)
    .await
    .map_err(|_| progress.may_have_been_sent())
# }
```

The same check works after cooperative cancellation. A deadline during DNS, TCP, a proxy tunnel or TLS setup can leave the request certainly unsent. Setup traffic such as CONNECT or a TLS ClientHello is separate from the request to the service. A ready or reused connection can carry the request immediately. A true result leaves receipt and execution unknown.

For an explicit redirect chain, pass the same handle to `advanced::execute_tracked(&client, &prepared, cancellation, &mut progress)` on every hop. An earlier request that could have been written counts even if the next TLS handshake stalls. Use a fresh handle for each independent call.

The client reuses eligible HTTP/1.1 connections, configuration and TLS state. Clones share the pool; independently built clients have separate pools and trust settings. Each origin retains at most eight idle connections, with a 90-second idle timeout. This does not cap active concurrency, the number of origins, or total connections across origins; [a host sets that limit](#limiting-calls-in-flight). Completing an application call does not promise that its connection is already idle; the backend can race pool checkout with connection establishment.

The backend may recover an original request that it proves was never serialized when an idle connection is unusable. It never automatically repeats a request after serialization began or may have begun. Proven-unsent recovery can involve more than one connection or internal dispatch attempt within the existing total deadline. It does not authorize retries of status responses, partial writes, body failures, deadline failures after start or ambiguous outcomes. The outer reqwest retry policy remains disabled. Exact reqwest, hyper and hyper-util dependency constraints keep the qualified request-ownership behavior in ordinary consumer resolution; backend upgrades require renewed source and socket qualification.

Redirect following, proxies from the environment or system settings, automatic cookies/authentication, referrer generation, TLS early data and transparent gzip/brotli/deflate/zstd decoding by the HTTP stack remain disabled. To follow a redirect explicitly, derive the next request from the outcome with `PreparedRequest::follow_redirect` and execute it with `advanced::execute`; the [redirect example](examples/redirect.rs) follows a 303 on the same origin. Normal certificate and hostname validation remains enabled, with optional explicit additional trust roots. Default deadlines are 30 seconds through body delivery and 10 seconds for connection establishment. Connection establishment covers TCP, TLS and any proxy tunnel, and ends before the request is written. `Outcome::host_error_detail()` reports `DNS resolution failed`, `connection refused` or `TLS establishment failed` when the backend identifies that cause. Other failures at this stage, including a missed connect deadline, report `connection or TLS establishment failed`. Nothing of the request was sent after any of these: `upload()` is `NotStarted`, and the code is `NotSent` unless the request follows a redirect, whose first request was sent. The total deadline reads `request deadline exceeded` when it ends a call before a response arrives, and `response body deadline exceeded` during the body.

If the connection closes before the client receives complete response headers, `Outcome::host_error_detail()` reports `connection closed before a response was received` when the backend identifies the closure. If hyper canceled the request before it started, the detail is `request dispatch failed`. Upload state remains `Unknown`.

If the headers arrived and the backend reports an incomplete message or unexpected end of the body, the detail is `the connection closed before the whole body arrived`. The outcome retains the status and any body bytes received.

For a direct connection to the exact host `localhost`, the client uses only `127.0.0.1` and `::1` without consulting the system resolver. It connects on the URL's port or the scheme's default port. Other names, including subdomains of `localhost`, use normal resolution. See [RFC 6761 §6.3](https://www.rfc-editor.org/rfc/rfc6761#section-6.3).

`ClientBuilder::user_agent(value)` sets a `User-Agent` sent only on requests whose prepared fields carry none: a declared `User-Agent` header parameter or an explicit header of that name, in any case, is sent instead. The client also sends it on a CONNECT request to a proxy. By default no `User-Agent` is sent. The value must be an HTTP field value ([RFC9110 §5.5](https://www.rfc-editor.org/rfc/rfc9110#section-5.5)): no control character other than horizontal tab and no leading or trailing space or tab, the rule the core applies to every request field. Otherwise `build` refuses with `InvalidHeader`, even if a later call supplies a valid value. Obsolete non-ASCII text is a field value and is admitted; the `User-Agent` product grammar is not checked.

The client reads no proxy configuration from the environment (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` or their lowercase forms) or from system settings, and by default connects directly. `ClientBuilder::proxy(proxy)` routes requests through a proxy the host supplies as `proxy::Proxy`, the backend's type: `Proxy::http`, `Proxy::https` or `Proxy::all` for one proxy, or `Proxy::custom` to choose by destination origin, where returning `None` connects directly. Proxies are consulted in the order added and the first that matches carries the request. A plain `http` request goes to an HTTP proxy in absolute form with its exact target, fields and body, so that proxy sees every credential the request carries. An `https` request goes through a CONNECT tunnel: the proxy sees the destination host and port, the configured User-Agent and any proxy credential, and the origin's TLS is end to end. Credential origins remain the destination's.

Through a proxy, redirects stay unfollowed and a request is never repeated after it may have been sent. A proxy's `407` to a plain request is that request's outcome, with its status, `Proxy-Authenticate` and body. A `407` to CONNECT arrives before the request is sent and fails the connection with no response: the outcome has a `NotSent` error, or `TransportFailure` for a request that follows a redirect, and the detail `connection or TLS establishment failed`, which does not distinguish it from other tunnel failures. The client answers no proxy challenge. Configure the proxy's credentials with `Proxy::basic_auth`, sent as `Proxy-Authorization`; callers cannot supply that field. Two backend behaviors need care: a `Proxy::custom` closure whose returned URL does not parse connects directly rather than failing, and fields set with `Proxy::headers` are added to every plain request through that proxy, replacing prepared fields of the same name. The qualified proxy modes are listed in [connection reuse](https://github.com/openbindings/openapi-client/blob/main/rust/qualification/connection-reuse.md#explicit-proxies).

Before dispatch, the adapter refuses targets that its URL parser would change, including normalized encoded dot segments, altered host/scheme spelling and removed explicit default ports. It also refuses caller-controlled Host, Content-Length, Transfer-Encoding, Connection, Proxy-Connection, Proxy-Authorization, Keep-Alive, Upgrade, TE, Trailer and Expect fields. By default the companion sends `Accept-Encoding: identity` when the caller omits that field. An explicit value, including an empty value, is preserved. The backend generates Host/body framing and adds its default `Accept: */*` when none was prepared. Admitted request path/query and entity bytes are preserved. Header names are normalized; header values and duplicate values are exposed through the HTTP stack's HeaderMap order. Original wire header spelling/global order and response trailers are not available. Delivered responses explicitly report `HeaderFidelity::HostProcessed`; this is an explicit metadata fidelity boundary.

`Dispatched` means the core host callback was entered, not that a server received or executed the operation. Once a connection stands, upload state is `Unknown`, even when a complete response arrives, or `Incomplete` when the call ended before the connection took the last byte of a body over 128 KiB. It is never `Complete`. Preflight refusal, pre-cancellation and a failed connection have `NotStarted` upload evidence. The borrowed received-2xx reads accept complete incoming JSON without requiring complete upload. Applications requiring complete upload must check that evidence explicitly.

The companion continues to use strict `admit`/`invoke` and offers no host-managed replay option. Entered callbacks report `ReplayAssurance::NoReplayDeclared`; native preflight refusals report no assurance. This records the admitted declaration, not observed request attempts.

Response status, headers and retained bytes survive non-2xx results, redirects, truncation, late read failures, deadlines and cancellation. No `error_for_status` conversion discards the response. Retained body length is bounded by the prepared request's `Limits::body_bytes`; a further data/EOF observation distinguishes exact-limit completion from truncation. Truncation is not a transport failure; a JSON read of a truncated body refuses with `IncompleteBody` and the reason `Limit` of kind `BodyBytes`, whose `maximum` is that bound. Network/TLS/parser buffering is separate from this retained-byte bound. The HTTP header parser has a 256-field cap. Before copying its borrowed names/values, the adapter applies `prepared.response_admission().header_entries()` and `.header_bytes()` (the existing `Limits::headers` and `Limits::document_bytes` policy). It retains a prefix, stops at the first inadmissible entry, and reports `HeaderDelivery::Incomplete`; exact-limit EOF reports `Complete`. An already buffered oversized backend field is not copied into a core Header. The core independently applies final admission. The delivery fact describes enumeration of the backend's exposed fields, independently of HostProcessed fidelity and body completion. Truthful metadata cutoff alone creates no transport error: JSON refuses with `IncompleteHeaders`, and raw bytes/status/retained headers remain usable. Core omission counts do not estimate an uninspected backend tail.

Connection eligibility follows the HTTP backend's framing and lifecycle checks. A fully consumed, correctly framed response can leave a reusable connection even if the application refuses its status, JSON, metadata or retained-byte limit. Dropping an incomplete body lets the backend drain immediately available framing or close the connection; unread response bytes must not contaminate a later response. Cancellation or adapter refusal does not promise unconditional socket eviction.

By default, `Outcome::raw()` contains the wire representation after HTTP transfer framing, with `Provenance::Wire`. To have the companion decode gzip, build the client with `Client::builder().decode_gzip(true).build()?`. This sends `Accept-Encoding: gzip, identity` when the prepared request has no Accept-Encoding. A caller-supplied value, including an empty one, takes precedence. The option also applies to `advanced::execute`.

With decoding enabled, the companion removes each gzip layer, outermost first, including concatenated members. It accepts `x-gzip` as an alias, ignoring case. A complete decode has `Provenance::Decoded`. Response headers still describe the wire representation. In particular, Content-Encoding records the original coding list and Content-Length, if present, is the wire length. For a buffered response, `outcome.raw().unwrap().len()` gives the delivered length. [RFC 9110 §8.4](https://www.rfc-editor.org/rfc/rfc9110#section-8.4) and [§8.4.1.3](https://www.rfc-editor.org/rfc/rfc9110#section-8.4.1.3).

The companion skips decoding for HEAD, 204, 304, zero wire octets, incomplete headers or bodies, and any coding list containing a coding other than gzip or x-gzip. An empty gzip-labelled response stays empty, including on errors and redirects. If a buffered stream or its trailer is corrupt or truncated, the outcome keeps its status, headers and original wire bytes. For a complete nonempty JSON response with those coding headers, `body_json()` then returns `UnsupportedCoding`. A 401 still gives `HttpStatus` on a received-2xx read. Redirect bodies follow the same decoding rules as other responses.

The wire body and the output of each gzip layer have the same `ResponseAdmission::body_bytes` limit. A layer that yields one byte too many stops there. Its bounded prefix has `BodyState::Truncated` and `Provenance::HostDelivered`, since layers or trailers can remain unchecked. As with an oversized wire body, a JSON read gives `IncompleteBody` with the `BodyBytes` limit reason. The bound applies to each buffer. Decoding retains the original wire body for error recovery and, for nested codings, the previous layer while building the next. The decoder uses flate2 with its default Rust backend. [Decoder sources and notices](GZIP-NOTICES.md).

### When a call ends during its upload

A call that ends takes back the part of its upload that its connection has not taken, and the connection closes. This holds for cancellation, a deadline, a failed or truncated response and a dropped call, and it does not wait for a peer that has stopped reading. Response bytes already delivered stay on the outcome, and nothing is sent again.

A server can send its whole response while the upload is still under way:

- After a status of 400 or above, or a response that closes the connection, the call returns at once and the rest of the upload is not sent ([RFC 9112 §9.5](https://www.rfc-editor.org/rfc/rfc9112#section-9.5)).
- After any other response the server may still use the upload, so the call lasts until the connection has taken all of it. If the deadline or a cancellation comes first, the outcome keeps the complete response without a transport error, and `upload()` is `Incomplete`. After a cancellation `cancelled()` is also true, so `received_2xx()` refuses the outcome while `status()`, `raw()` and `body_json()` still read it. An observer gets the response bytes as they arrive in either case.

Keep a deadline for the second case. With no deadline, meaning a `timeout` too long to matter, a server that answers early and then stops reading can hold the call open without limit on macOS and Windows. A server that reads very slowly is bounded only by a deadline or a cancellation on every system.

Bytes that the connection has already taken are out of reach. If the peer stops reading, a body of up to 128 KiB, the last byte of a longer one, or up to 64 KiB buffered by TLS can hold the connection after the call, until the peer or the operating system ends it. Request headers of several hundred kilobytes can do the same, because they fill the space that the upload is taken back from. The backend sets a 30-second TCP user timeout on Linux, Android and Fuchsia. Other systems have no such setting here.

### Limiting calls in flight

The client starts every call it is given. A host that needs a limit holds a semaphore permit across each call, and shares the semaphore between every client the limit covers:

```no_run
# use dynamic_openapi_client::{Outcome, RequestBuilder};
# use dynamic_openapi_client_reqwest::Client;
use tokio::sync::Semaphore;

async fn send(limit: &Semaphore, client: &Client, request: RequestBuilder) -> Outcome {
    let _permit = limit.acquire().await.expect("the limit is never closed");
    client.send(request).await
}
```

The permit covers the whole upload, because the call does. A call that ends early releases its upload and connection when the connection's task next runs, without waiting for the peer, except for the bytes described above. Idle connections are extra, at most eight for each origin. Whether to queue or refuse, and how to divide the limit between tenants, is the host's choice.

### Observing responses as they arrive

`advanced::execute_tracked_observed` waits for the observer after each admitted chunk. A chunk may contain part of a record or several records. The observer makes a prompt, synchronous retention choice once it has complete headers for a supported representation. With `retain_prefix` returning `None`, uncoded bytes are still offered and the full admitted body remains available. With `Some(n)`, at most `n` bytes are kept for diagnostics. A body observed that way is never held whole, so `Limits::stream_bytes` bounds its total in place of `Limits::body_bytes`, separately on the wire and after decoding. By default there is no total: a server that keeps sending is stopped by the deadline, a cancellation or the observer. The same total timeout and cancellation cover callback waits. Returning false ends the exchange with a failed body.

A single gzip coding can be observed incrementally when decoding is enabled and a prefix was selected. The observer receives decoded bytes with original headers. Other coded responses follow the buffered path without chunk callbacks. An empty gzip-labelled wire response stays buffered. A corrupt stream can fail after earlier bytes were offered. Those bytes are never replayed. Inspect the final outcome even when callbacks succeeded.

For prefix-only delivery, `streamed_bytes()` counts offered bytes, including an offer interrupted or refused by the receiver. `stream_prefix()` returns the diagnostic prefix. `raw()` is absent and `body_json()` returns `IncompleteBody` even if the prefix happens to contain valid JSON. Check `body_state()` for completion. On truncation, `stream_limit()` distinguishes wire admission from decoded admission. Exceeding either allowance gives the reason `Limit` of kind `StreamBytes` with no transport error. A cutoff on the wire can leave fewer decoded bytes, even zero.

Cancellation races the actual request/body waits via `Cancellation::cancelled()`, preserves available response evidence and ends the local wait. It never asserts remote rollback or upload completion. Arbitrary backend error text, targets and header values are not formatted by adapter failures; fixed explicit-access detail labels identify the failure stage.

This unpublished optional companion supports the same finite OpenAPI operation scope as the core. It adds no schema evaluator, OAuth acquisition, protocol expansion, application retry policy or performance guarantee. The proven-unsent recovery exception above is the only permitted automatic request recovery.
