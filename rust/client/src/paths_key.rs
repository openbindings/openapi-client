//! Paths Object keys retain their authored identity for lookup.
use crate::{
    Diagnostic, ParameterLocation, diagnostics::Code, exact::Value, prepare::Parameter, uri,
};

pub(crate) fn components(key: &str) -> (&str, &str) {
    let mut expression = false;
    let mut query = None;
    for (index, c) in key.char_indices() {
        match c {
            '{' => expression = true,
            '}' => expression = false,
            '?' if !expression && query.is_none() => query = Some(index),
            '#' if !expression => return split(&key[..index], query),
            _ => {}
        }
    }
    split(key, query)
}

fn split(key: &str, query: Option<usize>) -> (&str, &str) {
    query.map_or((key, ""), |i| (&key[..i], &key[i + 1..]))
}

pub(crate) fn valid_template(key: &str, strict: bool) -> bool {
    let (path, query) = components(key);
    if !path.starts_with('/') || key.contains('\\') || strict && path.contains("//") {
        return false;
    }
    let mut names = std::collections::HashSet::new();
    for component in [path, query] {
        let mut rest = component;
        while let Some((literal, tail)) = rest.split_once('{') {
            let Some((name, after)) = tail.split_once('}') else {
                return false;
            };
            if literal.contains('}')
                || name.is_empty()
                || name.contains(['{', '?', '#', '/'])
                || strict && !names.insert(name)
            {
                return false;
            }
            rest = after;
        }
        if rest.contains('}') {
            return false;
        }
    }
    true
}

pub(crate) fn literal(text: &str, query: bool, limit: usize) -> Result<String, Diagnostic> {
    let mut remaining = limit;
    charge(&mut remaining, text.len(), limit)?;
    let mut out = String::with_capacity(text.len());
    let mut expr = false;
    for (i, c) in text.char_indices() {
        if c == '{' {
            expr = true;
        }
        let valid = c.is_ascii_alphanumeric()
            || "-._~!$&()*+,;=:@/".contains(c)
            || if query { c == '?' } else { c == '\'' }
            || c == '%'
                && text
                    .as_bytes()
                    .get(i + 1..i + 3)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit));
        if valid || expr {
            out.push(c);
        } else {
            charge(&mut remaining, 2 * c.len_utf8(), limit)?;
            out.push_str(&uri::encode(c.encode_utf8(&mut [0; 4])));
        }
        if c == '}' {
            expr = false;
        }
    }
    Ok(out)
}

pub(crate) fn fixed(query: &str, name: &str) -> bool {
    query
        .split('&')
        .any(|pair| !pair.contains('{') && decoded_name(pair) == name)
}
fn decoded_name(pair: &str) -> String {
    let name = pair.split_once('=').map_or(pair, |(n, _)| n);
    uri::percent_decode(&name.replace('+', " ")).unwrap_or_else(|_| name.into())
}

type Pairs = Vec<(String, String)>;

/// Expand pairs in key order. An optional absent parameter removes its entire pair.
pub(crate) fn expand(
    query: &str,
    parameters: &[Parameter],
    inputs: &[(usize, &Value, crate::prepare::Serialized)],
    limit: usize,
) -> Result<(Pairs, Vec<usize>), Diagnostic> {
    let mut result = Vec::new();
    let mut bare = Vec::new();
    let mut remaining = limit;
    for original in query.split('&').filter(|s| !s.is_empty()) {
        let mut rest = original;
        let mut pair = String::new();
        let mut omitted = false;
        while let Some((before, tail)) = rest.split_once('{') {
            let (name, after) = tail
                .split_once('}')
                .ok_or_else(|| Diagnostic::new(Code::InvalidDeclaration))?;
            let mut candidates = parameters.iter().enumerate().filter(|(_, p)| {
                p.name() == name
                    && matches!(
                        p.location(),
                        ParameterLocation::Path | ParameterLocation::Query
                    )
            });
            let (index, param) = candidates
                .next()
                .ok_or_else(|| Diagnostic::new(Code::InvalidDeclaration))?;
            if candidates.next().is_some() {
                return Err(Diagnostic::new(Code::InvalidDeclaration));
            }
            if let Some((_, value, serialized)) = inputs.iter().find(|(i, _, _)| *i == index) {
                if param.location() == ParameterLocation::Query
                    && decoded_name(original) == name
                    && original
                        .split_once('=')
                        .is_some_and(|(_, v)| v == format!("{{{name}}}"))
                {
                    for (k, v) in &serialized.pairs {
                        charge(&mut remaining, k.len() + v.len() + 1, limit)?;
                        result.push((k.clone(), v.clone()));
                    }
                    omitted = true;
                } else {
                    let literal = literal(before, true, remaining)?;
                    charge(&mut remaining, literal.len(), limit)?;
                    pair.push_str(&literal);
                    let decimal = crate::style::decimal(value, remaining)?;
                    let expansion;
                    let text = if let Some(text) = decimal.as_deref().or_else(|| value.as_str()) {
                        text
                    } else if matches!(
                        value.kind(),
                        crate::exact::ValueKind::Array | crate::exact::ValueKind::Object
                    ) {
                        // Inline expansions occupy one component. Preserve each emitted name and value
                        // when the declared style produces more than one pair.
                        if param.location() == ParameterLocation::Path {
                            expansion = uri::percent_decode(&serialized.value)?;
                        } else {
                            let mut text = String::new();
                            for (i, (k, v)) in serialized.pairs.iter().enumerate() {
                                if i > 0 {
                                    text.push('&');
                                }
                                if serialized.pairs.len() != 1 || decoded_name(k) != param.name() {
                                    text.push_str(&uri::percent_decode(k)?);
                                    text.push('=');
                                }
                                text.push_str(&uri::percent_decode(v)?);
                            }
                            expansion = text;
                        }
                        &expansion
                    } else {
                        value.raw()
                    };
                    crate::style::encode(
                        text.as_bytes(),
                        crate::style::Escape::Style {
                            reserved: false,
                            path: false,
                            cookie: false,
                            protected: crate::style::Protection::None,
                        },
                        |chunk| {
                            charge(&mut remaining, chunk.len(), limit)?;
                            pair.push_str(
                                std::str::from_utf8(chunk).expect("URI encoding is ASCII"),
                            );
                            Ok(())
                        },
                    )?;
                }
            } else {
                omitted = true;
            }
            rest = after;
        }
        if omitted {
            continue;
        }
        let tail = literal(rest, true, remaining)?;
        charge(&mut remaining, tail.len(), limit)?;
        pair.push_str(&tail);
        if let Some((name, value)) = pair.split_once('=') {
            result.push((name.into(), value.into()));
        } else {
            bare.push(result.len());
            result.push((pair, String::new()));
        }
    }
    Ok((result, bare))
}
fn charge(remaining: &mut usize, bytes: usize, limit: usize) -> Result<(), Diagnostic> {
    *remaining = remaining.checked_sub(bytes).ok_or_else(|| {
        Diagnostic::limited(
            crate::diagnostics::LimitKind::TargetBytes,
            limit,
            limit.saturating_add(1),
        )
    })?;
    Ok(())
}
