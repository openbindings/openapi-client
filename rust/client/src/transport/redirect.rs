//! The explicit redirect step: derive the next request from a redirect outcome.
//! Method, content and header rules follow the Fetch standard's HTTP-redirect
//! fetch, which RFC 9110 §15.4 describes as the behavior practice converged on.
use super::{HeaderDelivery, Outcome, PreparedRequest};
use crate::diagnostics::{Code, DiagnosticContext, DiagnosticReason, LimitKind, RedirectRefusal};
use crate::inspect::Method;
use crate::{Diagnostic, Header};

/// Header fields that describe content; they are removed with the content.
const CONTENT_HEADERS: [&str; 4] = [
    "content-type",
    "content-encoding",
    "content-language",
    "content-location",
];

fn refusal(code: Code, reason: RedirectRefusal) -> Diagnostic {
    Diagnostic::new(code).reasoned(DiagnosticReason::Redirect(reason))
}
fn location() -> Diagnostic {
    refusal(Code::InvalidDestination, RedirectRefusal::Location)
        .contextual(DiagnosticContext::PreparedRequest)
}
fn named(field: &Header, name: &str) -> bool {
    field.name().eq_ignore_ascii_case(name)
}

impl PreparedRequest {
    /// The request that follows the redirect in `outcome`, which this request produced.
    /// It derives the request and sends nothing; invoking it is a separate, admitted
    /// call the caller chooses to make. The response body is not read.
    ///
    /// `Ok(None)` means there is no redirect to follow and the outcome is final: no
    /// response arrived, its status is not 301, 302, 303, 307 or 308, or it has no
    /// `Location` field.
    ///
    /// 301 and 302 turn POST into GET without content and keep any other method;
    /// 303 turns every method but GET and HEAD into GET without content, and a GET
    /// keeps any content it has; 307 and 308 keep the method and content. Dropping
    /// content also removes `Content-Type`, `Content-Encoding`, `Content-Language`
    /// and `Content-Location`. A `Content-Length` generated for the first request
    /// is omitted so that the transport frames the redirect. The step resolves
    /// `Location` against this request's target and serializes it using the URL
    /// Standard, omitting the fragment.
    /// This includes shortening literal and percent-encoded dot segments.
    ///
    /// The next target is that resolved `Location`: the step adds no query pair and
    /// removes none, so a query credential reaches it only when the `Location`
    /// carries it. On the same origin (scheme, host and effective port, compared as
    /// credential origins are) the request keeps its remaining header fields,
    /// credentials among them. On another origin it loses every credential applied
    /// in a header or a cookie, together with every sensitive, `Authorization`,
    /// `Proxy-Authorization` and `Cookie` field. A query credential the `Location`
    /// repeats stays within the origins its credential was granted for: the step
    /// refuses to carry it to any other. Prepare a new request to send a credential
    /// to another origin.
    /// [`credential_schemes`](Self::credential_schemes) on the derived request lists
    /// only the credentials it still carries.
    ///
    /// Refusals: an opaque redirect is [`Code::OpaqueRedirect`]; invalid evidence is
    /// [`Code::InvalidHostEvidence`], with [`RedirectRefusal::HeaderDelivery`] unless
    /// header delivery is `Complete` with no core omission; an unusable `Location` or
    /// an https to http redirect is [`Code::InvalidDestination`] with
    /// [`RedirectRefusal::Location`] or [`RedirectRefusal::Downgrade`]; a chain longer
    /// than `Limits::redirects` is a [`Code::Limit`] of [`LimitKind::Redirects`]; a
    /// `Location` that carries a query credential to an origin outside its grant is
    /// [`Code::CredentialOrigin`], with the scheme in a
    /// [`DiagnosticContext::Credential`] context. After a refusal the outcome is final
    /// and stays inspectable.
    pub fn follow_redirect(
        &self,
        outcome: &Outcome,
    ) -> Result<Option<PreparedRequest>, Diagnostic> {
        let Some(response) = outcome.response.as_ref() else {
            return Ok(None);
        };
        let input = &response.input;
        // A browser's manual redirect exposes neither status nor Location.
        if input.opaque_redirect {
            return Err(Diagnostic::new(Code::OpaqueRedirect));
        }
        let status = input.status;
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(None);
        }
        if let Some(invalid) = &response.validation {
            return Err(invalid.clone());
        }
        // A truncated header list could hide or forge a Location field.
        if input.header_delivery != HeaderDelivery::Complete || response.omitted_header_lines > 0 {
            return Err(refusal(
                Code::InvalidHostEvidence,
                RedirectRefusal::HeaderDelivery,
            ));
        }
        let mut fields = input.headers.iter().filter(|h| named(h, "location"));
        let Some(field) = fields.next() else {
            return Ok(None);
        };
        if fields.next().is_some() {
            return Err(location());
        }
        let reference = std::str::from_utf8(field.value()).map_err(|_| location())?;
        let target =
            crate::uri::redirect_target(reference, &self.target).map_err(|_| location())?;
        let to = crate::uri::origin(&target).map_err(|_| location())?;
        if self.redirects >= self.limits.redirects {
            return Err(Diagnostic::limited(
                LimitKind::Redirects,
                self.limits.redirects,
                self.redirects.saturating_add(1),
            ));
        }
        let from = crate::uri::origin(&self.target)?;
        if from.starts_with("https:") && to.starts_with("http:") {
            return Err(
                refusal(Code::InvalidDestination, RedirectRefusal::Downgrade)
                    .contextual(DiagnosticContext::PreparedRequest),
            );
        }
        let same_origin = from == to;
        if target.len() > self.limits.target_bytes {
            return Err(Diagnostic::limited(
                LimitKind::TargetBytes,
                self.limits.target_bytes,
                target.len(),
            )
            .contextual(DiagnosticContext::PreparedRequest));
        }
        let without_content = match status {
            301 | 302 => matches!(self.method, Method::Post),
            303 => !matches!(self.method, Method::Get | Method::Head),
            _ => false,
        };
        let headers: Vec<Header> = self
            .headers
            .iter()
            .filter(|h| {
                (same_origin || !h.carries_credentials())
                    && !(self.generated_content_length && named(h, "content-length"))
                    && !(without_content && CONTENT_HEADERS.iter().any(|name| named(h, name)))
            })
            .cloned()
            .collect();
        // Judge every credential preparation applied, not only those this hop
        // carried: a later Location can carry a query credential again. A carried
        // credential must stay within its grant. Header and cookie credentials only
        // remain on the origin they were applied for; a query credential remains
        // wherever the Location repeats it, which may be another origin.
        let mut credential_schemes = Vec::new();
        for credential in self.applied.iter() {
            if !credential.carried_by(&target, &headers) {
                continue;
            }
            if !credential.permits(&to) {
                return Err(Diagnostic::new(Code::CredentialOrigin).contextual(
                    DiagnosticContext::Credential {
                        scheme: credential.scheme.clone(),
                    },
                ));
            }
            credential_schemes.push(credential.scheme.clone());
        }
        crate::prepare::sort_names(&mut credential_schemes);
        let (method, body, body_kind) = if without_content {
            (Method::Get, None, "absent")
        } else {
            (self.method.clone(), self.body.clone(), self.body_kind)
        };
        Ok(Some(PreparedRequest {
            operation: self.operation.clone(),
            compiled: self.compiled.clone(),
            method,
            target,
            headers,
            body,
            body_kind,
            generated_content_length: false,
            limits: self.limits.clone(),
            redirects: self.redirects + 1,
            applied: self.applied.clone(),
            credential_schemes,
        }))
    }
}
