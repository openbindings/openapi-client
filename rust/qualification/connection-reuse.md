# Native connection reuse qualification

The native companion reuses eligible HTTP/1.1 connections between a client and
its clones, retaining up to eight idle connections per scheme/authority with a
90-second idle timeout. Active concurrency and the number of origins remain
caller-controlled. Idle timeout is not a promise that physical socket closure
occurs at exactly ninety seconds.

The native client permits recovery only when the backend proves the original
request was never serialized.
It forbids automatic replay after serialization began or may have begun. The
core invokes its callback once; the companion has no retry loop and retains
`reqwest::retry::never()`. Upload completion remains unknown after backend
execution starts, even if a complete response arrives. Multiple proven-unsent
connection attempts share the existing total request deadline.

## Source basis for no replay

The qualified backend is reqwest 0.13.5, hyper-util 0.1.21 and hyper 1.12.0.
The companion constrains those already-used packages exactly, with default
features disabled on its direct hyper/hyper-util constraints. The public
`Certificate` and builder-error types remain reqwest's types. There is no backend
fork, local registry patch required by consumers, runtime inspection hook or
alternative public execution path.

In the pinned hyper-util HTTP/1 client, internal recovery requires both a reused
connection and recovery of the original request through `take_message()`
(`src/client/legacy/client.rs`, retry loop and `send_request`). The criterion is
ownership of a wholly unsent request, not method idempotence or a cloneable body.
Hyper can return that ownership while the message remains queued or dispatch is
not ready. Once HTTP/1 dispatch extracts the request head/body for serialization
(`src/proto/h1/dispatch.rs`, `poll_msg`), it retains only the completion callback;
subsequent errors and callback destruction have no original message to return.
Those errors cannot enter the recovered-request retry branch. This conservative
boundary precedes possible wire visibility. The alternate checkout retry path
is HTTP/2-only; the companion explicitly selects HTTP/1 even under feature
unification. Reqwest's separate outer retry policy declines every retry.

Exact constraints deliberately make backend upgrades require review and
qualification of these ownership paths. They also trade dependency-resolution
flexibility for the qualified contract. A library Cargo.lock alone would not
constrain a consuming workspace's transitive versions. These three are the
companion's only exact requirements; its other dependencies, including tokio,
http and bytes, use caret ranges ([dependency requirements](../README.md#dependency-requirements)).
The external archive driver checks that the archive's exact requirements equal
the qualified workspace lock's backend versions, compares the selected backend
versions and checksums with that lock, retaining every matching version, and
checks reqwest's actual hyper/hyper-util dependency edges. Caller source
patches/overrides are outside the registry-source qualification.

## Cancellation before a write

For a tracked call, reqwest's `Body::wrap` carries the progress handle with the
original request, including one with no content. The wrapper delegates its
length and frames. In hyper 1.12.0, the HTTP/1 dispatcher (`src/proto/h1/dispatch.rs`,
`poll_write`) calls `body.is_end_stream()` after taking the message and before
`write_head`, even for an empty body. That call records a possible send. The
connection task alone can write the head, after hyper-util selected a ready
connection. This covers fresh connections, pool checkout and a forwarded proxy
request. CONNECT and TLS setup use the connector's own messages. Hyper's HTTP/2
dispatcher also checks the body before submitting headers to h2, although the
companion selects HTTP/1.1 under HTTP/2 feature unification.

Dropping the send while establishing the connection releases the original body.
If a connection task still owns a queued body, it could write *after* the drop.
`SendProgress` therefore requires both sole ownership and a clear framing flag
to report certainly unsent. A later explicit hop cannot clear the flag.
Middleware can inspect a size hint before connecting, and headers can precede
the first payload frame.

## Taking back an upload

In hyper 1.12.0, `Buffered::poll_shutdown` (`src/proto/h1/io.rs`) flushes the
write buffer before it shuts the socket down. A dispatcher that closes because
its response wait was dropped (`src/proto/h1/dispatch.rs`, `poll_read_head`)
therefore waits for the peer to read. Reqwest 0.13.5 exposes no write timeout or
connection abort, and its connector layer cannot wrap a connection's I/O.

An error from the request body takes another path. `poll_write` returns it
through `poll_catch`, which ends the dispatcher without a flush, and dropping the
connection closes the socket. `src/upload.rs` relies on three facts:

- Hyper polls the body only while its write buffer has room, below 417,792 bytes
  and 16 buffers. An upload has at most three 128 KiB frames there at a time,
  which leaves that room when the request head is below 24,576 bytes. A longer
  head leaves it once the socket has taken the excess.
- Hyper drops the body once it has the last byte. That byte is therefore a frame
  of its own, offered after the rest has been written.
- `poll_read` runs before `poll_write`, and a dropped response wait makes it
  close with a flush. The ended call leaves that wait with the body, so the body
  fails first. This applies only after the connection has asked for a frame, so
  the request is no longer inside that wait.

`tests/upload_release.rs` checks this over plain loopback sockets, and partly
over TLS, with peers that stop reading. rustls accepts up to 64 KiB while its
socket is blocked, and hyper counts those bytes as written. A tail held there,
or a last byte or single-frame body held by hyper, is not taken back.

## Complementary test layers

The deterministic backend test controls its executor and in-memory I/O. It
warms a connection, enqueues the next request without polling serialization,
then injects stale closure. Recovery enabled yields a fresh connection and one
complete request on each connection; disabled recovery returns failure. A
separate injection after seven written bytes fails without a replacement attempt.
The original standalone probe remains preserved in the development evidence.

This lower-layer test uses GET with an empty body and an equivalent outer Never
policy. It does not by itself test reqwest's complete private composition or
arbitrary request bodies. The source audit and actual marked-POST socket tests
provide complementary evidence. TCP accepts alone cannot distinguish an empty
connection-establishment race from an application replay.

The socket recorder observes connection IDs, TLS handshakes, request starts,
complete requests and partial bytes. Tests use unique call markers, explicit
server channels and joined shutdown. Positive idle readiness is observed through
a pinned, test-only hyper-util tracing event on a current-thread runtime. The
event occurs during synchronous pool insertion; it is not a production API and
does not alter the companion's pooling behavior. No sleep is used to infer
readiness or request receipt.

The matrix covers HTTP/TLS reuse and clones, separate origins and trust settings,
complete/chunked/close-delimited framing, malformed/incomplete bodies, body and
metadata limits, application refusals, cancellation and deadlines, concurrent
calls, idle capacity/expiry, stale closure and partial/full started POSTs. A
complete framed response may remain reusable after an application refusal;
deliberately withheld framing must not contaminate the next explicit call.

The stale-socket cases distinguish server-observed closure from a racy closure.
They do not deterministically control the backend's private checkout/serialization
interleaving or claim proof of the internal unsent-recovery branch. Unstable
hyper tracing is not enabled merely to expose that state. The controlled
in-memory test supplies the private-branch evidence.

## Explicit proxies

The companion acquires no proxy configuration. `Client::builder` calls reqwest's
`no_proxy`, which clears its proxy list and disables the system matcher; a host
proxy added with `ClientBuilder::proxy` goes through reqwest's `ClientBuilder::proxy`,
which also leaves that matcher disabled. The system matcher is the only path that
reads `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, their lowercase forms
or `REQUEST_METHOD`, so with or without a host proxy it is never constructed.
Explicit `Proxy` constructors read no environment; reqwest's `NoProxy::from_env`,
which the companion does not re-export, reads `NO_PROXY` only when a host calls it.

Proxy routing adds no request path. In reqwest 0.13.5 it happens inside connection
establishment (`src/connect.rs`, `connect_via_proxy`): an `http` destination
connects to the proxy and marks the connection proxied, and an `https` destination
gets a hyper-util `Tunnel` that sends CONNECT and reads the proxy's reply before
TLS starts. The request then enters the same hyper-util `send_request` loop
described above, which writes absolute form on a proxied connection and recovers
only a request whose ownership it gets back unsent. A tunnel failure, a `407`
included, ends connection establishment before the request reaches any
connection; reqwest's outer policy remains `retry::never()`. Pool keys stay the
destination's scheme and authority.

Qualified over loopback (`tests/proxy.rs`, `tests/no_ambient_proxy.rs`):

- An HTTP forward proxy (`Proxy::http`, `Proxy::all`) for `http` destinations: the
  exact prepared target in absolute form, `Host`, fields and body, the configured
  User-Agent and `Proxy::basic_auth`'s `Proxy-Authorization`; the proxy's `407`
  delivered as the response with its status, `Proxy-Authenticate` and body and no
  second attempt; a `307` neither followed nor repeated; a connection closed after
  the whole request is read is not replayed, and nothing reaches the origin directly.
- `Proxy::custom` choosing per destination: a matched origin through the proxy, an
  unmatched one directly, and a returned URL that does not parse directly as well.
- A CONNECT tunnel through a plain-TCP HTTP proxy (`Proxy::https`) for `https`
  destinations: `CONNECT host:port` with `Host` and the configured User-Agent and
  no origin credential, end-to-end TLS to the origin under an explicit trust root
  and the exact request inside; a `407` to CONNECT as a connection failure with no
  response and no second CONNECT; a closure after the whole request is read inside
  the tunnel without a replay; and a `307` inside the tunnel not followed.
- With every proxy variable pointing at a silent listener, a default client, a
  client whose only proxy cannot match the destination and a client whose custom
  proxy returns `None` all connect directly.

Not qualified: HTTPS proxies (TLS to the proxy itself, configured separately in
reqwest), SOCKS proxies (the companion does not enable reqwest's `socks` feature),
`Proxy::headers` and `NoProxy` lists, proxy authentication other than a
preconfigured Basic credential, IPv6 destinations through a proxy, pooled
connection reuse and stale-connection recovery through a proxy, and any proxy
beyond loopback. The fixture proxies are scripted test code, so behavior that
depends on a real proxy's own policies is outside this qualification.

## Replaying qualification

Run `python3 rust/qualification/verify.py <output-directory>` from the repository
root. In addition to workspace tests and existing core/native public consumers,
the native archive driver copies the actual packaged integration tests and
fixtures into a separate consuming crate. It runs them under default,
arbitrary_precision, backend-unified and combined features; backend-unified
enables reqwest HTTP/2 and gzip dependencies while the companion must retain its
HTTP/1 restriction and keep transparent backend decoding disabled. Ordinary example dependencies remain
unchanged; archived test-only dependencies are development dependencies in that
consumer. No workspace implementation is substituted for either extracted crate.

`backend-graph.json` records selected versions/checksums and dependency edges.
Command logs and consumer manifests/locks are preserved, including failures.
The development packet `design/openapi-connection-reuse-2026-10-10` in the parent
workspace binds final source/packages, independent reviews, probe observations
and any fixture corrections. Claims about passing runs belong to those exact
receipts, rather than this description of the maintained checks.

This qualification establishes connection and handshake reuse and the stated
failure boundaries. It makes no latency, throughput or universal performance
claim. JSON-indexing measurements remain separately scoped in
`response-indexing.md`; enabling pooling does not remeasure those results.
