# Dynamic OpenAPI for Rust

Load an OpenAPI description at runtime, inspect its operations, and call them
with ordinary Rust data. The maintained packages are unpublished (`0.0.0`,
`publish = false`): [the core client](client/README.md),
[native HTTP](reqwest/README.md), and [Wasm Fetch](fetch/README.md).
Start with the native HTTP path in the [client tutorial](client/README.md).

## Four jobs

1. **Load.** `Document::parse` takes supplied JSON/YAML bytes, an optional
   retrieval base, and `Limits`. It accepts Swagger 2.0 and OpenAPI 3.0, 3.1 and
   3.2 families without changing their edition. [Run `load`](client/examples/load.rs).
2. **List and describe.** Enumerate `operations()`, check `discovery_complete()`
   and `graph_issues()`, then read each operation's effective `describe()`,
   `servers()` or focused `parameters()`. [Run `inspect`](client/examples/inspect.rs).
3. **Build and send natively.** Create a native `Client`, build with
   `operation.request().parameter(..., &value).json(&model)`, and await
   `client.send(request)`. [Run `send`](reqwest/examples/send.rs).
4. **Read the outcome.** Keep the immutable outcome for status, headers, bytes,
   upload and errors. Read a typed received 2xx with the compiled excerpt below;
   `body_json()` also admits non-2xx bodies. [Run `read_response`](reqwest/examples/read_response.rs).

<!-- include: rust/reqwest/examples/read_response.rs#success-body -->
```rust,ignore
let created: support::Created = outcome.received_2xx_json()?;
assert_eq!(created.id, 9_007_199_254_740_993);
println!("created: {}", created.name);
```
<!-- endinclude -->

For a refusal, inspect `Diagnostic::reason()` and `context()`, then build a fresh
request with the corrected input. [Run `correction`](client/examples/correction.rs).
The tutorial includes the short correction example and complete run commands.
These excerpts are included from compiled examples and checked by
`python3 rust/qualification/docs.py`; they need the example's surrounding setup.

## Scope and verification

OpenAPI and its cited RFCs are the only behavioral authority. Our choices are
labelled client policies. The single [capability and policy matrix](client/CAPABILITIES.md)
links every row to implementation evidence and records verification scope.
Edition admission does not establish complete feature coverage. Acquisition,
schema evaluation, streaming and remaining codecs are open capabilities.

Advanced contracts live in [exact values and Serde](client/EXACT.md),
[loading](client/LOADING.md), [graphs](client/GRAPH.md), [schemas](client/SCHEMAS.md),
[forms](client/FORMS.md), [parameter serialization](client/SERIALIZATION.md), and
[custom hosts](client/HOSTS.md).

From the repository root with Rust 1.99.0, Python 3.13+ and locked dependencies,
run `python3 rust/qualification/verify.py`. It checks excerpts, matrix evidence,
dependency requirements, formatting, lint, tests/doctests, fixtures and packaged
consumers. Native tests and examples need loopback sockets. Browser/Worker
qualification has additional
tooling and runtime gates in [the release guide](../docs/release-qualification.md).
Use cached dependencies and `CARGO_NET_OFFLINE=true` for offline replay.
CI also checks the locked dependencies against the RustSec advisory database,
and their licenses and sources, with `cargo deny check advisories licenses sources`
under [the dependency policy](deny.toml).
The non-default `qualification` feature is unsupported test instrumentation;
ordinary consumers omit it.

### Dependency requirements

Library manifests state caret requirements at the oldest supported release, so
a consumer can share one compatible tokio, serde or http with its other
dependencies. [`Cargo.lock`](Cargo.lock) records the qualified versions: checks
run against it and the packaged-consumer drivers start from it. Update the lock
to adopt a release; raise a minimum only when code or an advisory needs it. The
exception is native HTTP's reqwest, hyper and hyper-util: its no-replay contract
is an audit of those exact releases ([connection reuse](qualification/connection-reuse.md)),
so they stay `=` pinned and change only with renewed qualification.
`qualification/dependency_policy.py` enforces this for the library crates.
Unpublished qualification crates may pin a tool's version, as the bridge does
for the `wasm-bindgen` CLI.

When a path template expands to a concrete path for the same method and server, request preparation returns `InvalidDestination`. Its `ConcretePath` reason identifies both declared Paths keys.

Two embedded schemas can claim the same normalized identifier. Resolving that identifier or a fragment under it returns `IdentityCollision` with both declaration positions. Other schema references in the document remain usable.

A relative OpenAPI 3.2 `$self` without a retrieval URI identifies the document privately. Local references resolve against that identity. References to unknown resources under it have no retrieval URI.


In OpenAPI 3.2, `FormField::named_properties()` reads applicable `properties`, `patternProperties` and `additionalProperties` entries through references and `allOf`. Patterns match in linear time. A pattern with a lookaround or a backreference reports `FormReason::PropertyPattern` with `Code::UnsupportedSchema`, and an invalid one with `Code::InvalidDeclaration`. Compiling and matching count against `Limits::schema_fact_work`. Empty and boolean dynamic declarations leave the default available. Null items keep their schema position and contribute no bytes.

`ArrayFormats::visit_pairs` and `visit_form_pairs` expose the logical name/value pairs in request order before percent encoding or multipart framing. An item that cannot produce one styled pair carrying the original name has the reason `FormReason::ItemPair`. OpenAPI 3.2 sends pairs in order when two query or cookie parameters produce the same name.

In Swagger 2.0, an empty query or formData value is sent only when its effective declaration sets `allowEmptyValue: true`. Otherwise preparation refuses it with `UnsupportedValue` before any I/O. Each emitted pair or field counts, so one empty `multi` item needs the flag, and a joined collection needs it only when the whole join is empty. A zero-octet `Part::bytes` value for a `type: file` field is an empty file and is sent without the flag. For any other field it is an empty value and needs the flag. Omitted values, `null`, `[]`, nonempty bytes, raw bodies and OpenAPI 3.x parameters keep their existing behavior.

Swagger 2.0 does not say whether a query parameter's flag governs a value that another source sends under its name. This client applies the same check to every pair that supplies the declared parameter. An empty apiKey credential sent through a declared query parameter of the same name needs that parameter's flag, and its refusal names the scheme. An empty literal Paths key pair for the declared name, such as `?tag=` or a bare `?tag`, needs the flag too and the refusal has no parameter context. An apiKey with no declared query parameter of its name is unaffected. A Paths key template follows the declaration of the parameter it names. A query parameter's own pairs are checked before they are placed under its name or an alias, and a path parameter in the query is not checked.
