# Public caller and ownership sketch

The flat source index owns immutable bytes behind `Arc`. After the depth check, serde_json validates the complete text with Serde's `IgnoredAny`. The index uses serde_json's byte offsets to retain each key and child token in the source. It preserves decoded member names, authored order and exact numeric spelling. It rejects duplicate decoded names with both key ranges. Construction and destruction are iterative.

`Document` owns an immutable exact JSON document and an operation index. `Operation` and `Value` retain their owner independently of the temporary caller buffer or document variable. Values expose original tokens, decoded strings, ordered members, checked numeric conveniences and source locations. Schema inspection returns authored values and context only. A failed parse retains original bytes and a safe located diagnostic, including the explicit lone-surrogate limitation.

Operations are selected by path/method, stable owned handle or unique operation ID. Lazy compiled operation state is independent of per-call selections/values/credentials; its owner-bounded cache never retains per-call secrets. Preparation yields immutable method, target, ordered headers and owned finite bytes. Server/media/security elections are explicit when ambiguous.

`PreparedRequest::invoke` takes a cancellation token, host capability declaration and a callback returning a future. The callback need not be Send; native Send futures are possible when its captures are Send. It receives owned finite dispatch data. Outcomes keep dispatch, upload, response, delivered bytes/provenance, cancellation and failures distinct. Core performs preflight, credential and final request checks; arbitrary callback allocations and remote effects remain host responsibilities.

OpenAPI references use fluent-uri for URI components and an RFC 3986 §5.2 resolver that removes literal dot segments only. The explicit HTTP redirect step uses the `url` crate to resolve and serialize a response's `Location` as the URL Standard specifies. Native and Fetch both require their URL parsers to preserve the prepared target.

Fixed resource defaults are in `qualification/fixtures/limits.json`. Per-instance limits may reduce the profile's resource ceilings; the engine will not accept a larger recursion ceiling without separate qualification. Limits produce errors, never truncated successful documents. Request payloads are finite; delivered response truncation retains metadata and partial bytes explicitly.

Client policies to qualify: reject null/empty-container/nested parameter values; preserve exact numeric spellings in serialization; percent-encode non-unreserved URI data; serialize cookie pairs with `; `; do not percent-encode headers; reject leading/trailing header whitespace and controls; use explicit UTF-8 Basic credentials with forbidden colon/control validation. SDK diagnostics display stable codes and source byte locations, never raw credentials or arbitrary callback text.

Public examples will compile these flows from a fresh local package: document-driven inspection/selection/preparation/invocation; operation handle after document drop; source/schema inspection; native Send and host-local Rc callbacks. The browser/workerd bridge remains qualification glue and owns disposable handles to this same engine.

The qualified layout reserves the exact node/queue capacity after serde_json has validated the complete grammar. A small structural counting pass skips quoted strings and excludes object member names; it does not interpret values or accept grammar. This avoids repeated large vector reallocations. Qualification found that macOS retained those freed allocation blocks despite zero live-byte growth: a 100-cycle stress process peaked around 716 MiB before reservation and 68 MiB in the first corrected measurement. The final report carries repeated timing evidence and the parsing-time tradeoff; the backing-owner representation and public semantics are unchanged.

## Description loading with serde_json 1.0.157

| Description | Bytes | Operations | Median at `1ad3df18` (1.0.151) | Median at `3d6b594e` (1.0.157) |
| --- | ---: | ---: | ---: | ---: |
| GitHub REST API 1.1.4 | 15,271,139 | 1,288 | 228.323 ms | 228.455 ms |
| [Small fixture](qualification/fixtures/normal.json) | 2,011 | 8 | 70.188 µs | 67.955 µs |

Each load timed `ResourceInput::at`, `DocumentBuilder::new`, `add_with_cancellation` and `build_with_cancellation` on input already in memory. Document destruction followed the timer. Both revisions completed discovery with a 32 MiB document limit, a 1,000,000-node limit and default graph limits. The GitHub input had SHA-256 `d2da0df0ced5258503eba99567fa1346734a942e9f96f81cae1a2d835a60dc8f`.

The benchmark used locked release builds on arm64 macOS with Rust 1.99.0. After a warm-up pair per input, 12 measured pairs alternated which revision ran first. Each sample timed one GitHub load or averaged 200 small loads in a fresh process.
