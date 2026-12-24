//! Optional native HTTP transport with an explicit conservative fidelity profile.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod gzip;
mod observed;
mod progress;
mod upload;

pub use progress::SendProgress;

use dynamic_openapi_client::diagnostics::Code;
use dynamic_openapi_client::transport::{
    BodyState, HeaderDelivery, HeaderFidelity, HostCapabilities, PreparedRequest, Provenance,
    ResponseAdmission, ResponseInput, StreamEvidence, StreamLimit, TransportResult, UploadState,
};
use dynamic_openapi_client::{
    Cancellation, Credential, Diagnostic, Header, Outcome, RequestBuilder,
};
use std::{
    error::Error,
    fmt, io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

/// Explicit TLS trust configuration using the backend's certificate type.
pub mod tls {
    /// Additional trust root. Hostname and certificate checks stay enabled.
    pub use reqwest::Certificate;
}
use tls::Certificate;

/// Explicit proxy routing using the backend's proxy type.
pub mod proxy {
    /// A proxy the host supplies; see [`ClientBuilder::proxy`](crate::ClientBuilder::proxy).
    /// `Proxy::custom` routes per destination origin.
    pub use reqwest::Proxy;
}
use proxy::Proxy;

const FORBIDDEN: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "proxy-connection",
    "proxy-authorization",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "expect",
];

/// Reusable configuration, credentials and TLS state for native Tokio HTTP/1.1.
///
/// Clones share eligible HTTP/1.1 connections. The backend may recover a request
/// proven never serialized when an idle connection is unusable; it never
/// automatically repeats a request after serialization began or may have begun.
#[derive(Clone)]
pub struct Client {
    inner: reqwest::Client,
    credentials: Arc<[(String, Credential)]>,
    server: Option<DefaultServer>,
    decode_gzip: bool,
    timeout: Duration,
    capabilities: Arc<HostCapabilities>,
}
impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("configured_credentials", &self.credentials.len())
            .field("default_server", &self.server.is_some())
            .finish_non_exhaustive()
    }
}

/// The server election a client applies to a request that makes none of its own.
#[derive(Clone)]
enum DefaultServer {
    Index(usize),
    BaseUrl(Arc<str>),
}

/// Configure deadlines, explicit trust roots, origin-scoped core credentials, a
/// default server or base URL, a default User-Agent, proxies and gzip decoding. The
/// backend restrictions cannot be disabled through this builder.
pub struct ClientBuilder {
    inner: reqwest::ClientBuilder,
    credentials: Vec<(String, Credential)>,
    server: Option<DefaultServer>,
    decode_gzip: bool,
    timeout: Duration,
    refusal: Option<Diagnostic>,
}
impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("configured_credentials", &self.credentials.len())
            .field("default_server", &self.server.is_some())
            .field("refused", &self.refusal.is_some())
            .finish_non_exhaustive()
    }
}
impl ClientBuilder {
    /// Add a credential for a declared security scheme. Core preparation checks
    /// its allowed origins. Duplicate entries cause core duplicate refusal.
    pub fn credential(mut self, scheme: impl Into<String>, credential: Credential) -> Self {
        self.credentials.push((scheme.into(), credential));
        self
    }

    /// Elect this authored server index for every request that makes no server
    /// election of its own with `RequestBuilder::server` or `RequestBuilder::base_url`;
    /// the request's own election takes precedence. The index applies to each
    /// operation's effective servers, so an operation without it refuses with
    /// [`Code::InvalidSelection`], and a request's `server_variable` values apply to
    /// the server it elects. A later `server` or `base_url` call replaces this one.
    /// By default a request with several usable servers must elect one.
    pub fn server(mut self, index: usize) -> Self {
        self.server = Some(DefaultServer::Index(index));
        self
    }

    /// Send every request that makes no server election of its own to this base URL,
    /// as `RequestBuilder::base_url` does: an absolute `http` or `https` URL without
    /// userinfo, query or fragment, which replaces the operation's effective servers
    /// and which every origin check uses. The request's own `server` or `base_url`
    /// election takes precedence. Preparation checks the URL, so an unusable one
    /// refuses each request that uses it. A later `server` or `base_url` call replaces
    /// this one.
    pub fn base_url(mut self, url: impl AsRef<str>) -> Self {
        self.server = Some(DefaultServer::BaseUrl(Arc::from(url.as_ref())));
        self
    }

    /// Set the deadline from backend execution through response-body completion.
    /// The default is 30 seconds; zero requests an immediate deadline.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Decode responses whose content codings are all gzip or x-gzip. By default
    /// the companion delivers wire bytes. When enabled, requests without an
    /// explicit Accept-Encoding advertise `gzip, identity`. The response byte
    /// limit applies to the wire body and each decoded layer.
    pub fn decode_gzip(mut self, enabled: bool) -> Self {
        self.decode_gzip = enabled;
        self
    }

    /// Set the connection deadline, which covers TCP, TLS and any proxy tunnel. The
    /// default is 10 seconds. Missing it is a connection failure: the request was not
    /// sent, and the outcome's detail is `connection or TLS establishment failed`.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.connect_timeout(timeout);
        self
    }

    /// Trust an additional explicit certificate. Native trust and normal
    /// hostname/certificate verification remain enabled.
    pub fn add_root_certificate(mut self, certificate: Certificate) -> Self {
        self.inner = self.inner.tls_certs_merge([certificate]);
        self
    }

    /// Send this `User-Agent` on every request whose prepared fields carry none;
    /// a declared header parameter or an explicit header of that name is sent
    /// instead. It also identifies the client on a CONNECT request to a proxy.
    /// By default no User-Agent is sent.
    ///
    /// The value must be an HTTP field value (RFC 9110 §5.5): no control character
    /// other than horizontal tab, and no leading or trailing space or tab. Otherwise
    /// `build` refuses with [`Code::InvalidHeader`], whatever later calls supply.
    /// A later valid value replaces an earlier one.
    pub fn user_agent(mut self, value: impl AsRef<[u8]>) -> Self {
        let value = value.as_ref();
        let padded = |b: Option<&u8>| b.is_some_and(|b| b" \t".contains(b));
        match reqwest::header::HeaderValue::from_bytes(value) {
            Ok(field) if !padded(value.first()) && !padded(value.last()) => {
                self.inner = self.inner.user_agent(field);
            }
            _ => {
                self.refusal
                    .get_or_insert_with(|| Diagnostic::new(Code::InvalidHeader));
            }
        }
        self
    }

    /// Route requests through a proxy the host supplies. The client reads no proxy
    /// configuration from the environment or the system, so without this option
    /// every request connects directly. Proxies are consulted in the order added
    /// and the first that matches a destination carries it; `Proxy::custom` routes
    /// per destination origin, and returning `None`, or a URL that does not parse,
    /// connects directly.
    ///
    /// A plain `http` request is sent to an HTTP proxy in absolute form, whole: the
    /// proxy sees its target, fields and body, credentials included. An `https`
    /// request goes through a CONNECT tunnel: the proxy sees the destination host
    /// and port and the configured User-Agent, never the request. Redirects stay
    /// unfollowed, the no-replay contract
    /// is unchanged, and a proxy's own `407` to a plain request is the outcome's
    /// response; a `407` to CONNECT fails the connection, with no response.
    pub fn proxy(mut self, proxy: Proxy) -> Self {
        self.inner = self.inner.proxy(proxy);
        self
    }

    /// Build the configured native client without making a request.
    /// The first refused option's diagnostic is returned.
    pub fn build(self) -> Result<Client, Diagnostic> {
        if let Some(refusal) = self.refusal {
            return Err(refusal);
        }
        Ok(Client {
            inner: self.inner.timeout(self.timeout).build().map_err(|_| {
                Diagnostic::from(dynamic_openapi_client::diagnostics::HostRefusal::Configuration)
            })?,
            credentials: self.credentials.into(),
            server: self.server,
            decode_gzip: self.decode_gzip,
            timeout: self.timeout,
            capabilities: Arc::new(capabilities()),
        })
    }
}

impl Client {
    /// Build a client using the documented deadlines and no configured credentials.
    pub fn new() -> Result<Self, Diagnostic> {
        Self::builder().build()
    }

    /// Begin configuring a client. It cannot acquire ambient authentication,
    /// cookies or proxy configuration, follow redirects or replay a started request;
    /// it uses a proxy only when the host supplies one with `ClientBuilder::proxy`.
    /// For direct connections, it resolves the exact host `localhost` to
    /// `127.0.0.1` and `::1` without consulting the system resolver
    /// ([RFC 6761 §6.3](https://www.rfc-editor.org/rfc/rfc6761#section-6.3)).
    /// Proven-never-serialized recovery is permitted within the request deadline.
    pub fn builder() -> ClientBuilder {
        let inner = reqwest::Client::builder()
            .tls_backend_rustls()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .no_proxy()
            .resolve_to_addrs(
                "localhost",
                &[
                    (Ipv4Addr::LOCALHOST, 0).into(),
                    (Ipv6Addr::LOCALHOST, 0).into(),
                ],
            )
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .http1_only()
            .pool_max_idle_per_host(8)
            .pool_idle_timeout(Duration::from_secs(90))
            .http1_max_headers(256)
            .connect_timeout(Duration::from_secs(10));
        ClientBuilder {
            inner,
            credentials: Vec::new(),
            server: None,
            decode_gzip: false,
            timeout: Duration::from_secs(30),
            refusal: None,
        }
    }

    /// Consume a checked builder, applying configured scoped credentials once before
    /// preparation, then the configured default server or base URL. Per-call/default
    /// credential duplicates refuse rather than overriding; the request's own server
    /// election overrides the default server. Preparation and I/O share the builder's
    /// cancellation token. Preparation failure returns a non-dispatched Outcome with
    /// the actual corrective diagnostic.
    pub async fn send(&self, request: RequestBuilder) -> Outcome {
        self.send_inner(request, None).await
    }

    /// As [`send`](Self::send), recording whether the request could have been
    /// written. Inspect `progress` after the future completes or is dropped.
    /// Cancellation during connection setup can return an outcome with
    /// `Dispatched` and an `Unknown` upload. Use
    /// [`SendProgress::may_have_been_sent`] to tell whether a write was possible.
    pub async fn send_tracked(
        &self,
        request: RequestBuilder,
        progress: &mut SendProgress,
    ) -> Outcome {
        self.send_inner(request, Some(progress)).await
    }

    async fn send_inner(
        &self,
        mut request: RequestBuilder,
        progress: Option<&mut SendProgress>,
    ) -> Outcome {
        for (scheme, credential) in self.credentials.iter() {
            request = request.credential(scheme.as_str(), credential.clone());
        }
        request = match &self.server {
            Some(DefaultServer::Index(index)) => request.default_server(*index),
            Some(DefaultServer::BaseUrl(url)) => request.default_base_url(url),
            None => request,
        };
        let (prepared, cancellation) = dynamic_openapi_client::advanced::prepare(request);
        match prepared {
            Ok(prepared) => advanced::execute_inner(self, &prepared, cancellation, progress).await,
            Err(error) => Outcome::not_dispatched(error, cancellation.is_cancelled(), None),
        }
    }

    async fn exchange(
        &self,
        request: reqwest::Request,
        upload: Option<upload::Upload>,
        admission: ResponseAdmission,
        cancellation: Cancellation,
        observer: Option<&mut impl advanced::ResponseObserver>,
    ) -> TransportResult {
        if cancellation.is_cancelled() {
            return failed(
                None,
                UploadState::NotStarted,
                "local cancellation before backend execution",
            );
        }
        let cancelled = cancellation.cancelled();
        tokio::pin!(cancelled);
        let decode_gzip = self.decode_gzip && request.method() != reqwest::Method::HEAD;
        let started = tokio::time::Instant::now();
        let mut call = upload::Call::new(self.inner.execute(request), upload);
        let mut response = tokio::select! {
            biased;
            () = &mut cancelled => return failed(None, call.end(), "local cancellation during request"),
            result = call.response() => match result {
                Ok(response) => response,
                Err(error) => {
                    let upload = call.end();
                    // Nothing is sent before the connection stands, and nothing is retried.
                    let upload = if error.is_connect() {
                        UploadState::NotStarted
                    } else {
                        upload
                    };
                    return failed(None, upload, request_error(&error));
                }
            },
        };
        let status = response.status().as_u16();
        let refused = status >= 400 || closing(&response);
        let (headers, header_delivery) = collect_headers(
            response
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
            admission.header_entries(),
            admission.header_bytes(),
        );
        let limit = admission.body_bytes();
        let layers = if decode_gzip
            && !matches!(status, 204 | 304)
            && header_delivery == HeaderDelivery::Complete
        {
            gzip::layers(&headers)
        } else {
            None
        };
        let observation = observer.and_then(|receiver| {
            if !(100..=599).contains(&status) || header_delivery != HeaderDelivery::Complete {
                return None;
            }
            let coded = response
                .headers()
                .contains_key(reqwest::header::CONTENT_ENCODING);
            if coded && layers != Some(1) {
                return None;
            }
            let retention = receiver
                .retain_prefix(status, &headers)
                .map(|n| n.min(limit));
            if coded && retention.is_none() {
                return None;
            }
            Some((receiver, retention, coded))
        });
        let (bytes, state, detail, provenance, stream) = if let Some((receiver, retention, gzip)) =
            observation
        {
            // A body kept only as a prefix is never held whole, so its own total bounds it.
            let (retained, limit) = match retention {
                Some(prefix) => (prefix, admission.stream_bytes()),
                None => (limit, limit),
            };
            // Only observation carries the incremental decoder and callback future.
            // Reuse the request's cancellation waiter across body and consumer waits.
            Box::pin(
                observed::Body {
                    observer: receiver,
                    status,
                    headers: &headers,
                    started,
                    timeout: self.timeout,
                    cancellation: &cancellation,
                    retained,
                    offered: 0,
                    bytes: Vec::new(),
                    wire: 0,
                    cutoff: None,
                }
                .read(
                    &mut response,
                    limit,
                    gzip,
                    retention.is_some(),
                    cancelled.as_mut(),
                ),
            )
            .await
        } else {
            let mut bytes = Vec::new();
            let (mut state, mut detail) = loop {
                let chunk = tokio::select! {
                    biased;
                    () = &mut cancelled => break (BodyState::Failed, Some("local cancellation during response body")),
                    result = response.chunk() => result,
                };
                match chunk {
                    Ok(None) => break (BodyState::Complete, None),
                    Ok(Some(chunk)) => {
                        if !append_bounded(&mut bytes, &chunk, limit) {
                            break (BodyState::Truncated, None);
                        }
                    }
                    Err(error) => break (BodyState::Failed, Some(body_error(&error))),
                }
            };
            let mut provenance = Provenance::Wire;
            if state == BodyState::Complete
                && !bytes.is_empty()
                && let Some(layers) = layers
            {
                let remaining = self.timeout.saturating_sub(started.elapsed());
                let decoded = tokio::select! {
                    biased;
                    () = &mut cancelled => Err("local cancellation during response body"),
                    result = tokio::time::timeout(remaining, gzip::decode(&bytes, layers, limit)) =>
                        result.map_err(|_| "response body deadline exceeded"),
                };
                match decoded {
                    Ok(Some((body, delivery))) => {
                        bytes = body;
                        state = delivery;
                        provenance = if state == BodyState::Complete {
                            Provenance::Decoded
                        } else {
                            Provenance::HostDelivered
                        };
                    }
                    Ok(None) => {} // Preserve wire evidence when any layer fails to decode.
                    Err(message) => {
                        state = BodyState::Failed;
                        detail = Some(message);
                    }
                }
            }
            (bytes, state, detail, provenance, None)
        };
        // A server that answers early may still use the rest of the upload, so
        // the call lasts until that is delivered. One that refuses the request
        // or is closing the connection has no use for it (RFC 9112 section 9.5).
        if state == BodyState::Complete && !refused {
            tokio::select! {
                biased;
                () = call.uploaded() => {}
                () = &mut cancelled => {}
                () = tokio::time::sleep(self.timeout.saturating_sub(started.elapsed())) => {}
            }
        }
        TransportResult {
            response: Some({
                let mut response =
                    ResponseInput::new(status, headers, bytes.into(), state, provenance);
                response.stream = stream;
                response.header_fidelity = HeaderFidelity::HostProcessed;
                response.header_delivery = header_delivery;
                response
            }),
            upload: call.end(),
            error_detail: detail.map(Arc::from),
        }
    }
}

/// Deliberate execution of an already prepared request.
/// No client credential defaults are applied after preparation.
pub mod advanced {
    use super::*;

    /// Execute a prepared request and preserve available response evidence.
    /// An unusable idle connection may be replaced only while the backend can
    /// recover the original request before serialization has begun.
    ///
    /// Unsupported URL spelling or transport-controlled headers refuse before
    /// dispatch. After entering backend execution, upload completion is unknown.
    /// Cancellation stops the local wait without asserting remote cancellation.
    pub async fn execute(
        client: &Client,
        prepared: &PreparedRequest,
        cancellation: Cancellation,
    ) -> Outcome {
        execute_inner(client, prepared, cancellation, None).await
    }

    /// As [`execute`], recording whether the request could have been written.
    /// Pass the same progress handle to each step of an explicit redirect.
    pub async fn execute_tracked(
        client: &Client,
        prepared: &PreparedRequest,
        cancellation: Cancellation,
        progress: &mut SendProgress,
    ) -> Outcome {
        execute_inner(client, prepared, cancellation, Some(progress)).await
    }

    /// Asynchronous observation of admitted body bytes before the next read.
    /// Boundaries are arbitrary. A record may span many chunks, or a chunk
    /// may contain many records. No chunk establishes successful completion.
    pub trait ResponseObserver {
        /// Select a diagnostic prefix bound after headers and before body reads.
        /// `Some(n)` retains at most n bytes for diagnostics. `None` retains
        /// the ordinary body. Uncoded chunks are offered in both modes.
        /// A gzip response stays buffered without callbacks unless `Some` is
        /// selected. This synchronous choice should return promptly.
        fn retain_prefix(&mut self, _status: u16, _headers: &[Header]) -> Option<usize> {
            None
        }
        /// Resolve true to continue, false to end this exchange with a failed
        /// body. The request deadline and cancellation apply during the wait.
        fn chunk(
            &mut self,
            status: u16,
            headers: &[Header],
            bytes: &[u8],
        ) -> impl std::future::Future<Output = bool>;
    }

    struct Unobserved;
    impl ResponseObserver for Unobserved {
        async fn chunk(&mut self, _: u16, _: &[Header], _: &[u8]) -> bool {
            true
        }
    }

    /// Like [`execute_tracked`], offering admitted body bytes while reading.
    /// The observer receives no chunk callbacks on an empty body, incomplete headers
    /// or an unsupported coding. When gzip decoding is enabled, selecting a prefix
    /// for a single gzip coding receives decoded chunks. The original headers stay
    /// intact. Trailer checks may fail after output. It must select applicable statuses and
    /// representations from the headers. Always inspect the final [`Outcome`],
    /// which distinguishes streaming evidence from buffered bodies, even on late failure.
    pub async fn execute_tracked_observed(
        client: &Client,
        prepared: &PreparedRequest,
        cancellation: Cancellation,
        progress: &mut SendProgress,
        observer: &mut impl ResponseObserver,
    ) -> Outcome {
        execute_maybe_observed(
            client,
            prepared,
            cancellation,
            Some(progress),
            Some(observer),
        )
        .await
    }

    pub(super) fn execute_inner(
        client: &Client,
        prepared: &PreparedRequest,
        cancellation: Cancellation,
        progress: Option<&mut SendProgress>,
    ) -> impl std::future::Future<Output = Outcome> {
        execute_maybe_observed(
            client,
            prepared,
            cancellation,
            progress,
            None::<&mut Unobserved>,
        )
    }

    async fn execute_maybe_observed(
        client: &Client,
        prepared: &PreparedRequest,
        cancellation: Cancellation,
        progress: Option<&mut SendProgress>,
        observer: Option<&mut impl ResponseObserver>,
    ) -> Outcome {
        if let Err(error) = cancellation.check() {
            return Outcome::not_dispatched(error, true, None);
        }
        let capabilities = &client.capabilities;
        if let Err(error) = capabilities.admit(prepared) {
            return Outcome::not_dispatched(
                error,
                cancellation.is_cancelled(),
                Some(Arc::from("native request profile refused")),
            );
        }
        let request = match backend_request(prepared, client.decode_gzip) {
            Ok(request) => request,
            Err(detail) => {
                return Outcome::not_dispatched(
                    Diagnostic::new(Code::HostCapability),
                    cancellation.is_cancelled(),
                    Some(Arc::from(detail)),
                );
            }
        };
        prepared
            .invoke(cancellation, capabilities, |dispatch, cancellation| {
                let admission = dispatch.response_admission();
                let mut request = request;
                let body = dispatch.body();
                // Hyper omits the length for empty bodies and absent content.
                let length = body.map_or(0, |bytes| bytes.len());
                if prepared.requires_content_length()
                    || length == 0
                        && (body.is_some()
                            || matches!(
                                *request.method(),
                                reqwest::Method::POST
                                    | reqwest::Method::PUT
                                    | reqwest::Method::PATCH
                            ))
                {
                    request
                        .headers_mut()
                        .insert(reqwest::header::CONTENT_LENGTH, length.into());
                }
                let mut upload = None;
                if let Some(body) = body {
                    let (body, hold) = upload::Upload::new(body);
                    *request.body_mut() = Some(body);
                    upload = hold;
                }
                if let Some(progress) = progress {
                    let body = request.body_mut().take().unwrap_or_default();
                    *request.body_mut() = Some(progress.observe(body));
                }
                client.exchange(request, upload, admission, cancellation, observer)
            })
            .await
    }
}

// Report whether the whole chunk fit. Grow geometrically up to the admitted bound.
fn append_bounded(bytes: &mut Vec<u8>, chunk: &[u8], limit: usize) -> bool {
    let count = chunk.len().min(limit - bytes.len());
    let needed = bytes.len() + count;
    if needed > bytes.capacity() {
        let capacity = needed.max(bytes.capacity().saturating_mul(2)).min(limit);
        bytes.reserve_exact(capacity - bytes.len());
    }
    bytes.extend_from_slice(&chunk[..count]);
    count == chunk.len()
}

// Inspect borrowed lengths before Header::new allocates either name or value.
// One next() beyond the entry limit distinguishes EOF from a known omission.
// Stop at the first inadmissible field: its syntax and the remaining tail are
// unclassified, and no total omitted count can be inferred from them.
fn collect_headers<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    entry_limit: usize,
    byte_limit: usize,
) -> (Vec<Header>, HeaderDelivery) {
    let mut headers = Vec::new();
    let mut bytes = 0usize;
    for (name, value) in entries {
        let total = bytes
            .checked_add(name.len())
            .and_then(|n| n.checked_add(value.len()));
        let Some(total) = total.filter(|n| *n <= byte_limit && headers.len() < entry_limit) else {
            return (headers, HeaderDelivery::Incomplete);
        };
        if headers.len() == headers.capacity() {
            let capacity = headers.capacity().saturating_mul(2).max(1).min(entry_limit);
            headers.reserve_exact(capacity - headers.len());
        }
        headers.push(Header::new(name, value));
        bytes = total;
    }
    (headers, HeaderDelivery::Complete)
}

fn capabilities() -> HostCapabilities {
    HostCapabilities {
        encoded_dot_segments: false,
        forbidden_headers: FORBIDDEN.iter().map(|name| (*name).to_owned()).collect(),
        ..HostCapabilities::programmable()
    }
}

fn backend_request(
    prepared: &PreparedRequest,
    decode_gzip: bool,
) -> Result<reqwest::Request, &'static str> {
    let url = reqwest::Url::parse(prepared.target()).map_err(|_| "target is not representable")?;
    if url.as_str() != prepared.target()
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("target would be normalized by the native HTTP stack");
    }
    let _: http::Uri = prepared
        .target()
        .parse()
        .map_err(|_| "target is not an HTTP URI")?;
    let method = reqwest::Method::from_bytes(prepared.method().as_str().as_bytes())
        .map_err(|_| "method is not representable")?;
    let mut request = reqwest::Request::new(method, url);
    for header in prepared.headers() {
        let name = reqwest::header::HeaderName::from_bytes(header.name().as_bytes())
            .map_err(|_| "header name is not representable")?;
        let mut value = reqwest::header::HeaderValue::from_bytes(header.value())
            .map_err(|_| "header value is not representable")?;
        value.set_sensitive(header.is_sensitive());
        request.headers_mut().append(name, value);
    }
    request
        .headers_mut()
        .entry(reqwest::header::ACCEPT_ENCODING)
        .or_insert(reqwest::header::HeaderValue::from_static(if decode_gzip {
            "gzip, identity"
        } else {
            "identity"
        }));
    Ok(request)
}

// Whether the server closes the connection after this response.
fn closing(response: &reqwest::Response) -> bool {
    let option = |name: &str| {
        response
            .headers()
            .get_all(reqwest::header::CONNECTION)
            .iter()
            .flat_map(|field| field.as_bytes().split(|&byte| byte == b','))
            .any(|option| option.trim_ascii().eq_ignore_ascii_case(name.as_bytes()))
    };
    option("close") || (response.version() < reqwest::Version::HTTP_11 && !option("keep-alive"))
}

fn failed(
    response: Option<ResponseInput>,
    upload: UploadState,
    detail: &'static str,
) -> TransportResult {
    TransportResult {
        response,
        upload,
        error_detail: Some(Arc::from(detail)),
    }
}

fn request_error(error: &reqwest::Error) -> &'static str {
    if error.is_connect() {
        return connection_error(error);
    }
    if error.is_timeout() {
        return "request deadline exceeded";
    }
    dispatch_error(error)
}

fn incomplete_message(cause: &(dyn Error + 'static)) -> bool {
    cause
        .downcast_ref::<hyper::Error>()
        .is_some_and(hyper::Error::is_incomplete_message)
        || cause
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof)
}

fn body_error(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        return "response body deadline exceeded";
    }
    if std::iter::successors(error.source(), |&cause| cause.source()).any(incomplete_message) {
        return "the connection closed before the whole body arrived";
    }
    "response body delivery failed"
}

fn dispatch_error(error: &(dyn Error + 'static)) -> &'static str {
    for cause in std::iter::successors(Some(error), |&cause| cause.source()) {
        if cause
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_canceled)
        {
            break;
        }
        if incomplete_message(cause)
            || cause.downcast_ref::<io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::BrokenPipe
                )
            })
        {
            return "connection closed before a response was received";
        }
    }
    "request dispatch failed"
}

// Check connection errors first so a connect deadline keeps its own classification.
// Return fixed details without exposing the backend's URLs or error text.
fn connection_error(error: &reqwest::Error) -> &'static str {
    let mut source = error.source();
    while let Some(cause) = source {
        let io_error = cause.downcast_ref::<io::Error>();
        if cause.is::<rustls::Error>() {
            return "TLS establishment failed";
        }
        if io_error.is_some_and(|error| error.kind() == io::ErrorKind::ConnectionRefused) {
            return "connection refused";
        }
        // The pinned hyper-util wraps resolver errors in a private ConnectError
        // whose Display is this fixed string, independent of the OS resolver.
        if cause.to_string() == "dns error" {
            return "DNS resolution failed";
        }
        // io::Error::source can skip its wrapped error, such as a rustls error.
        source = match io_error.and_then(io::Error::get_ref) {
            Some(inner) => Some(inner),
            None => cause.source(),
        };
    }
    "connection or TLS establishment failed"
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use dynamic_openapi_client::{Document, Limits};

    #[tokio::test]
    async fn fresh_connection_reset_before_dispatch() {
        use http_body_util::Empty;
        use hyper_util::rt::TokioIo;
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (peer, _) = listener.accept().await.unwrap();
        peer.set_zero_linger().unwrap();
        drop(peer);
        // Wait for the reset to reach the client before polling the HTTP driver.
        socket.readable().await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(socket))
            .await
            .unwrap();
        let request = http::Request::post("/")
            .body(Empty::<bytes::Bytes>::new())
            .unwrap();
        let pending = sender.try_send_request(request);
        let (_, result) = tokio::join!(connection, pending);
        let failure = result.unwrap_err();
        assert!(failure.message().is_some());
        let error = failure.into_error();
        assert!(error.is_canceled());
        assert_eq!(dispatch_error(&error), "request dispatch failed");
    }

    #[tokio::test]
    async fn resolver_failure_has_its_own_detail() {
        struct FailingResolver;
        impl reqwest::dns::Resolve for FailingResolver {
            fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
                assert_eq!(name.as_str(), "unresolved.invalid");
                Box::pin(async { Err(io::Error::other("test resolver failure").into()) })
            }
        }

        let mut builder = Client::builder();
        builder.inner = builder.inner.dns_resolver(Arc::new(FailingResolver));
        let client = builder.build().unwrap();
        let doc = Document::parse(
            br#"{
                "openapi": "3.1.0",
                "info": {"title": "test", "version": "1"},
                "servers": [{"url": "http://unresolved.invalid"}],
                "paths": {"/": {"get": {"operationId": "read", "responses": {"200": {"description": "ok"}}}}}
            }"#,
            None,
            Limits::default(),
        )
        .unwrap();
        let outcome = client
            .send(doc.operation_id("read").unwrap().request())
            .await;
        assert_eq!(outcome.error().unwrap().code(), Code::NotSent);
        assert_eq!(outcome.host_error_detail(), Some("DNS resolution failed"));
        assert_eq!(outcome.status(), None);
    }

    #[test]
    fn body_capacity_stops_at_an_uneven_limit() {
        let limit = 32_769;
        let mut bytes = Vec::new();
        assert!(append_bounded(&mut bytes, &[0; 16_384], limit));
        assert!(append_bounded(&mut bytes, &[0; 16_384], limit));
        assert!(!append_bounded(&mut bytes, &[1, 2], limit));
        assert_eq!(bytes.len(), limit);
        assert_eq!(bytes.last(), Some(&1));
        assert!(bytes.capacity() <= limit);
    }

    #[test]
    fn backend_request_defaults_accept_encoding_to_identity() {
        let doc = Document::parse(
            br#"{
                "openapi": "3.1.0",
                "info": {"title": "test", "version": "1"},
                "servers": [{"url": "http://example.test"}],
                "paths": {"/": {"get": {"operationId": "read", "responses": {"200": {"description": "ok"}}}}}
            }"#,
            None,
            Limits::default(),
        )
        .unwrap();
        let op = doc.operation_id("read").unwrap();
        let prepared = op.request().prepare().unwrap();
        let request = backend_request(&prepared, false).unwrap();
        assert_eq!(
            request.headers().get(reqwest::header::ACCEPT_ENCODING),
            Some(&reqwest::header::HeaderValue::from_static("identity"))
        );
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn empty_and_exact_count_observe_eof_without_inventing_omissions() {
        for limit in [0, 1] {
            let (headers, delivery) = collect_headers([], limit, 0);
            assert!(headers.is_empty());
            assert_eq!(delivery, HeaderDelivery::Complete);
        }
        let (headers, delivery) = collect_headers([("x", b"v".as_slice())], 1, 2);
        assert_eq!(headers.len(), 1);
        assert_eq!(delivery, HeaderDelivery::Complete);
        let visits = Cell::new(0);
        let entries = [
            ("x", b"v".as_slice()),
            ("next", b"v"),
            ("uninspected", b"v"),
        ];
        let (headers, delivery) = collect_headers(
            entries
                .into_iter()
                .inspect(|_| visits.set(visits.get() + 1)),
            1,
            100,
        );
        assert_eq!(headers.len(), 1);
        assert_eq!(delivery, HeaderDelivery::Incomplete);
        assert_eq!(visits.get(), 2);
    }

    #[test]
    fn byte_boundary_counts_both_name_and_value_and_stops_at_first_overflow() {
        let entries = [("x", b"ab".as_slice()), ("y", b"c"), ("z", b"d")];
        for (bound, retained, delivery) in [
            (0, 0, HeaderDelivery::Incomplete),
            (2, 0, HeaderDelivery::Incomplete),
            (3, 1, HeaderDelivery::Incomplete),
            (4, 1, HeaderDelivery::Incomplete),
            (5, 2, HeaderDelivery::Incomplete),
            (7, 3, HeaderDelivery::Complete),
        ] {
            let visits = Cell::new(0);
            let (headers, actual) = collect_headers(
                entries
                    .into_iter()
                    .inspect(|_| visits.set(visits.get() + 1)),
                3,
                bound,
            );
            assert_eq!(headers.len(), retained);
            assert_eq!(actual, delivery);
            assert_eq!(visits.get(), (retained + 1).min(3));
        }
        let (headers, delivery) = collect_headers([("x", b"ab".as_slice())], 1, 3);
        assert_eq!(headers[0].value(), b"ab");
        assert_eq!(delivery, HeaderDelivery::Complete);
    }

    #[test]
    fn oversized_borrowed_metadata_is_not_copied_and_growth_is_capped() {
        let large = vec![b'a'; 1024 * 1024]; // Already owned by the host fixture.
        for (count, bytes) in [(0, usize::MAX), (1, 4)] {
            let (headers, delivery) = collect_headers([("x", large.as_slice())], count, bytes);
            assert!(headers.is_empty());
            assert_eq!(headers.capacity(), 0);
            assert_eq!(delivery, HeaderDelivery::Incomplete);
        }
        let (headers, delivery) = collect_headers([("x", b"\xff\x80".as_slice()); 5], 5, 15);
        assert_eq!(headers.len(), 5);
        assert!(headers.capacity() <= 5);
        assert_eq!(headers[0].value(), b"\xff\x80");
        assert_eq!(delivery, HeaderDelivery::Complete);
    }
}
