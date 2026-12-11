//! RFC 3986 component handling and literal-dot resolution for OpenAPI references.
//! HTTP redirects use the URL Standard to resolve and serialize the next target.
#![doc = include_str!("../SERIALIZATION.md")]
use crate::Diagnostic;
use crate::diagnostics::Code;
use fluent_uri::UriRef;
use std::borrow::Cow;

fn invalid() -> Diagnostic {
    Diagnostic::new(Code::InvalidDestination)
}
/// Resolve a URI reference against an explicit absolute base, without normalization.
pub fn resolve(reference: &str, base: &str) -> Result<String, Diagnostic> {
    let r = UriRef::parse(reference).map_err(|_| invalid())?;
    let b = UriRef::parse(base).map_err(|_| invalid())?;
    if b.scheme().is_none() {
        return Err(Diagnostic::new(Code::MissingBase));
    }
    let (scheme, authority, path, query) = if r.scheme().is_some() {
        (
            r.scheme().map(|x| x.as_str()),
            r.authority().map(|x| x.as_str()),
            Cow::Owned(remove_dots(r.path().as_str())),
            r.query().map(|x| x.as_str()),
        )
    } else if r.authority().is_some() {
        (
            b.scheme().map(|x| x.as_str()),
            r.authority().map(|x| x.as_str()),
            Cow::Owned(remove_dots(r.path().as_str())),
            r.query().map(|x| x.as_str()),
        )
    } else if r.path().is_empty() {
        (
            b.scheme().map(|x| x.as_str()),
            b.authority().map(|x| x.as_str()),
            Cow::Borrowed(b.path().as_str()),
            r.query().or(b.query()).map(|x| x.as_str()),
        )
    } else {
        let path = if r.path().as_str().starts_with('/') {
            r.path().as_str().to_owned()
        } else {
            let prefix = if b.authority().is_some() && b.path().is_empty() {
                "/"
            } else {
                b.path()
                    .as_str()
                    .rsplit_once('/')
                    .map(|(s, _)| &b.path().as_str()[..s.len() + 1])
                    .unwrap_or("")
            };
            format!("{prefix}{}", r.path())
        };
        (
            b.scheme().map(|x| x.as_str()),
            b.authority().map(|x| x.as_str()),
            Cow::Owned(remove_dots(&path)),
            r.query().map(|x| x.as_str()),
        )
    };
    // Each component is already known. Reserve once rather than repeatedly
    // reallocating the destination while appending a schema-reference fragment.
    let capacity = scheme.map_or(0, |s| s.len() + 1)
        + authority.map_or(0, |a| a.len() + 2)
        + path.len()
        + query.map_or(0, |q| q.len() + 1)
        + r.fragment().map_or(0, |f| f.as_str().len() + 1);
    let mut result = String::with_capacity(capacity);
    if let Some(s) = scheme {
        result.push_str(s);
        result.push(':');
    }
    if let Some(a) = authority {
        result.push_str("//");
        result.push_str(a);
    }
    result.push_str(&path);
    if let Some(q) = query {
        result.push('?');
        result.push_str(q);
    }
    if let Some(f) = r.fragment() {
        result.push('#');
        result.push_str(f.as_str());
    }
    Ok(result)
}
fn remove_dots(path: &str) -> String {
    let mut input = path;
    let mut out = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(s) = input.strip_prefix("../") {
            input = s;
        } else if let Some(s) = input.strip_prefix("./") {
            input = s;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") {
            input = &input[3..];
            out.truncate(out.rfind('/').unwrap_or(0));
        } else if input == "/.." {
            input = "/";
            out.truncate(out.rfind('/').unwrap_or(0));
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let begin = usize::from(input.starts_with('/'));
            let end = input[begin..]
                .find('/')
                .map(|i| i + begin)
                .unwrap_or(input.len());
            out.push_str(&input[..end]);
            input = &input[end..];
        }
    }
    out
}
/// Validate an HTTP(S) destination and return its normalized origin only.
/// The caller retains the original target spelling for actual dispatch.
pub fn origin(target: &str) -> Result<String, Diagnostic> {
    let u = UriRef::parse(target).map_err(|_| invalid())?;
    let scheme = u
        .scheme()
        .ok_or_else(invalid)?
        .as_str()
        .to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || u.fragment().is_some() {
        return Err(invalid());
    }
    let a = u.authority().ok_or_else(invalid)?;
    if a.userinfo().is_some() || a.host().is_empty() {
        return Err(invalid());
    }
    let port = a
        .port_to_u16()
        .map_err(|_| invalid())?
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    // A percent triple's normal form is uppercase hexadecimal (RFC 3986 §6.2.2.1).
    let mut host = a.host().to_ascii_lowercase();
    for (i, _) in a.host().match_indices('%') {
        if let Some(hex) = host.get_mut(i + 1..i + 3) {
            hex.make_ascii_uppercase();
        }
    }
    Ok(format!("{scheme}://{host}:{port}"))
}
/// Resolve the HTTP Location using the host platforms' URL rules. Keep the
/// serialized query intact, including an empty query, and omit the fragment.
pub(crate) fn redirect_target(location: &str, target: &str) -> Result<String, Diagnostic> {
    let base = url::Url::parse(target).map_err(|_| invalid())?;
    let mut next = base.join(location).map_err(|_| invalid())?;
    next.set_fragment(None);
    Ok(next.into())
}
/// A variable substitution changed the meaning of a server URL.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerExpansionDefect {
    /// A path segment containing a substitution became a dot segment.
    DotSegment,
    /// A single leading slash became an authority delimiter.
    LeadingSlash,
    /// A variable introduced an unescaped space in the path.
    PathSpace,
}

/// Identify the first variable responsible for an invalid expansion, before URL parsing.
/// `length` provides the byte length of each substituted value in `expanded`.
pub fn server_expansion_defect<'a>(
    template: &'a str,
    expanded: &str,
    length: impl Fn(&str) -> Option<usize>,
) -> Option<(&'a str, ServerExpansionDefect)> {
    let mut offset = 0;
    let length = &length;
    let mut spans = template
        .split_inclusive('}')
        .filter_map(move |part| {
            let (literal, name) = part.strip_suffix('}')?.split_once('{')?;
            let start = offset + literal.len();
            offset = start + length(name)?;
            Some((start, offset, name))
        })
        .peekable();
    if template.starts_with('/') && !template.starts_with("//") && expanded.starts_with("//") {
        return spans
            .next()
            .map(|(_, _, name)| (name, ServerExpansionDefect::LeadingSlash));
    }
    let head = expanded.split(['?', '#']).next()?;
    let path = head
        .strip_prefix("//")
        .or_else(|| {
            head.split_once("://")
                .filter(|(scheme, _)| !scheme.contains('/'))
                .map(|(_, tail)| tail)
        })
        .map_or(head, |tail| tail.find('/').map_or("", |at| &tail[at..]));
    let mut start = head.len() - path.len();
    if path.contains(' ')
        && let Some((_, _, name)) = spans.clone().find(|&(first, last, _)| {
            first.max(start) < last.min(head.len())
                && head.as_bytes()[first.max(start)..last.min(head.len())].contains(&b' ')
        })
    {
        return Some((name, ServerExpansionDefect::PathSpace));
    }
    for segment in path.split('/') {
        let end = start + segment.len();
        if dot_segment(segment) {
            while spans
                .peek()
                .is_some_and(|&(first, last, _)| last < start || last == start && first != last)
            {
                spans.next();
            }
            if let Some(&(first, last, name)) = spans.peek()
                && (first < end || first == end && first == last)
            {
                return Some((name, ServerExpansionDefect::DotSegment));
            }
        }
        start = end + 1;
    }
    None
}

pub(crate) fn server_target(server: &str, base: Option<&str>) -> Result<String, Diagnostic> {
    // Read the authority using the host URL rules. Preserve the path so a host's
    // dot-segment handling still goes through its normal admission checks.
    let normalized;
    let server = if let Some((scheme, rest)) = server
        .split_once("://")
        .filter(|(s, _)| !s.contains(['/', '?', '#']))
    {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if authority.contains(['@', '\\']) || authority.chars().any(char::is_control) {
            return Err(invalid());
        }
        let parsed = url::Url::parse(&server[..scheme.len() + 3 + end]).map_err(|_| invalid())?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
            return Err(invalid());
        }
        normalized = format!("{}{}", parsed.origin().ascii_serialization(), &rest[end..]);
        normalized.as_str()
    } else {
        server
    };
    let u = UriRef::parse(server).map_err(|_| invalid())?;
    if u.query().is_some() || u.fragment().is_some() {
        return Err(invalid());
    }
    let resolved = if u.scheme().is_some() {
        resolve(server, server)?
    } else {
        resolve(
            server,
            base.ok_or_else(|| Diagnostic::new(Code::MissingBase))?,
        )?
    };
    let u = UriRef::parse(resolved.as_str()).map_err(|_| invalid())?;
    if u.query().is_some() || u.fragment().is_some() {
        return Err(invalid());
    }
    origin(&resolved)?;
    Ok(resolved)
}
/// A caller's base URL, refused unless absolute, then checked as an absolute server URL.
pub(crate) fn base_target(base: &str) -> Result<String, Diagnostic> {
    if !base.contains("://") {
        return Err(invalid());
    }
    server_target(base, None)
}
pub(crate) fn percent_decode(value: &str) -> Result<String, Diagnostic> {
    String::from_utf8(percent_decode_bytes(value)?)
        .map_err(|_| Diagnostic::new(Code::InvalidReference))
}
pub(crate) fn percent_decode_bytes(value: &str) -> Result<Vec<u8>, Diagnostic> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(Diagnostic::new(Code::InvalidReference));
            }
            let h = (bytes[i + 1] as char).to_digit(16);
            let l = (bytes[i + 2] as char).to_digit(16);
            match (h, l) {
                (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
                _ => return Err(Diagnostic::new(Code::InvalidReference)),
            }
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}
pub(crate) fn encode(value: &str) -> String {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    out
}
/// Whether percent-decoding would turn a full path segment into a dot segment.
/// Host adapters that normalize these segments must refuse the target.
pub fn has_encoded_dot_segment(target: &str) -> bool {
    UriRef::parse(target).ok().is_some_and(|u| {
        u.path()
            .as_str()
            .split('/')
            .any(|s| s.contains('%') && dot_segment(s))
    })
}

/// Whether a segment is a literal or percent-encoded single or double dot.
pub fn dot_segment(segment: &str) -> bool {
    [".", "..", "%2e", ".%2e", "%2e.", "%2e%2e"]
        .iter()
        .any(|dot| segment.eq_ignore_ascii_case(dot))
}
