//! Paths Object keys retain their authored identity for lookup.
use crate::{Diagnostic, ParameterLocation, diagnostics::Code, prepare::Parameter, uri};

/// Split an authored Paths key at query and fragment delimiters outside
/// template expressions. The query omits its leading delimiter. The fragment
/// is discarded. This function does not validate the key or expand variables.
pub fn components(key: &str) -> (&str, &str) {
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
    for (component, is_query) in [(path, false), (query, true)] {
        let mut rest = component;
        while let Some((literal, tail)) = rest.split_once('{') {
            let Some((name, after)) = tail.split_once('}') else {
                return false;
            };
            if literal.contains('}')
                || name.is_empty()
                || name.contains(['{', '/'])
                || ((!strict || is_query) && name.contains(['?', '#']))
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
    let mut out = String::new();
    let mut remaining = limit;
    append_literal(&mut out, text, query, &mut remaining, limit)?;
    Ok(out)
}
fn append_literal(
    out: &mut String,
    text: &str,
    query: bool,
    remaining: &mut usize,
    limit: usize,
) -> Result<(), Diagnostic> {
    charge(remaining, text.len(), limit)?;
    out.reserve(text.len());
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
            charge(remaining, 2 * c.len_utf8(), limit)?;
            out.push_str(&uri::encode(c.encode_utf8(&mut [0; 4])));
        }
        if c == '}' {
            expr = false;
        }
    }
    Ok(())
}

fn fixed_pairs(query: &str) -> impl Iterator<Item = &str> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.contains('{'))
}
pub(crate) fn fixed_names(query: &str) -> std::collections::HashSet<String> {
    fixed_pairs(query).map(decoded_name).collect()
}
/// Decoded names of literal pairs sent with an empty value. A pair without `=`
/// has an empty value, as `AppliedCredential::carried_by` reads it.
pub(crate) fn empty_fixed_names(query: &str) -> std::collections::HashSet<String> {
    fixed_pairs(query)
        .filter(|pair| pair.split_once('=').is_none_or(|(_, v)| v.is_empty()))
        .map(decoded_name)
        .collect()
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
    inputs: &[(usize, crate::prepare::Serialized)],
    limit: usize,
    mut carry: impl FnMut(usize, &(String, String)),
) -> Result<(Pairs, Vec<usize>), Diagnostic> {
    let mut result = Vec::new();
    let mut bare = Vec::new();
    let mut remaining = limit;
    for original in query.split('&').filter(|s| !s.is_empty()) {
        let mut rest = original;
        let mut pair = String::new();
        let mut omitted = false;
        let mut embedded = Vec::new();
        let mut present = false;
        let mut placed = false;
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
            if let Some((_, serialized)) = inputs.iter().find(|(i, _)| *i == index) {
                present = true;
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
                    placed = true;
                } else {
                    embedded.push(index);
                    append_literal(&mut pair, before, true, &mut remaining, limit)?;
                    let text = if param.location() == ParameterLocation::Path {
                        uri::percent_decode(&serialized.value)?
                    } else {
                        let mut text = String::new();
                        for (i, (k, v)) in serialized.pairs.iter().enumerate() {
                            if i > 0 {
                                text.push('&');
                            }
                            let decode = |s: &str| {
                                if param.content_encoded() {
                                    uri::percent_decode(&s.replace('+', " "))
                                } else {
                                    uri::percent_decode(s)
                                }
                            };
                            if serialized.pairs.len() != 1 || decoded_name(k) != param.name() {
                                text.push_str(&decode(k)?);
                                text.push('=');
                            }
                            text.push_str(&decode(v)?);
                        }
                        text
                    };
                    crate::style::encode(
                        text.as_bytes(),
                        crate::style::Escape::Style {
                            reserved: false,
                            path: false,
                            cookie: false,
                            protected: crate::style::Protection::None,
                        },
                        &mut |chunk| {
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
        if omitted && present {
            return Err(Diagnostic::new(Code::MissingInput));
        }
        if omitted || placed {
            continue;
        }
        append_literal(&mut pair, rest, true, &mut remaining, limit)?;
        if let Some((name, value)) = pair.split_once('=') {
            result.push((name.into(), value.into()));
        } else {
            bare.push(result.len());
            result.push((pair, String::new()));
        }
        for i in embedded {
            carry(i, result.last().unwrap());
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

#[cfg(test)]
mod tests {
    use super::{components, valid_template};

    #[test]
    fn path_delimiters_inside_expressions_belong_to_the_name_only_in_32() {
        for name in ["a?b", "a#b", "é?key=value#x"] {
            let path = format!("/items/{{{name}}}");
            let key = format!("{path}?fixed=1?2#fragment");
            assert_eq!(components(&key), (path.as_str(), "fixed=1?2"));
            assert!(valid_template(&key, true));
            assert!(!valid_template(&key, false));
            let query = format!("/items?var={{{name}}}");
            for strict in [true, false] {
                assert!(!valid_template(&query, strict));
            }
        }
        assert!(!valid_template("/items/{a#b}/{a#b}", true));
        assert!(!valid_template("/items/{a?b", true));
    }
}
